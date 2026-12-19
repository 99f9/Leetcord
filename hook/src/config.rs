//! Persistent Leetcord configuration (`leetcord_config.ini`),
//! Architectural Theme definitions, and Backup & Restore engine.
//! Zero external dependencies.

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Mutex, OnceLock};

pub const MIN_GAIN_DB: i16 = -12;
pub const MAX_GAIN_DB: i16 = 30;
pub const MIN_EQ_DB: i8 = -12;
pub const MAX_EQ_DB: i8 = 12;
pub const MAX_HAAS_MS: u8 = 20;
pub const GATE_OFF_DB: i16 = -60;
pub const MIN_FONT_SCALE_PCT: u16 = 85;
pub const MAX_FONT_SCALE_PCT: u16 = 130;

const BUNDLE_HEADER: &str = "# LEETCORD-BACKUP-V1";
const BUNDLE_CFG_MARK: &str = "---LEETCORD-CONFIG---";
const BUNDLE_LOG_MARK: &str = "---LEETCORD-MSGLOG---";

/// Built-in Architectural Control Plane UI themes (`design.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiTheme {
    /// Cal.com Ink — Default Dark (`#09090b` canvas, `#111113` surface, `#7c5cff` focus)
    CalInk = 0,
    /// Cal.com Alabaster — High-contrast Light (`#fafafa` canvas, `#ffffff` surface, `#6d4aff` focus)
    CalAlabaster = 1,
    /// Proton Obsidian — Deep violet-tinted ink with stronger Proton focus tones
    ProtonObsidian = 2,
    /// Terminal Zero — Pure console monochrome (`#070709` canvas, ultra-crisp hairlines)
    TerminalZero = 3,
}

#[allow(dead_code)]
impl UiTheme {
    pub const ALL: [UiTheme; 4] = [
        UiTheme::CalInk,
        UiTheme::CalAlabaster,
        UiTheme::ProtonObsidian,
        UiTheme::TerminalZero,
    ];

    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::CalAlabaster,
            2 => Self::ProtonObsidian,
            3 => Self::TerminalZero,
            _ => Self::CalInk,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CalInk => "cal-ink",
            Self::CalAlabaster => "cal-alabaster",
            Self::ProtonObsidian => "proton-obsidian",
            Self::TerminalZero => "terminal-zero",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "cal-alabaster" | "light" | "alabaster" => Self::CalAlabaster,
            "proton-obsidian" | "proton" | "obsidian" => Self::ProtonObsidian,
            "terminal-zero" | "terminal" | "mono" => Self::TerminalZero,
            _ => Self::CalInk,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::CalInk => "Dark",
            Self::CalAlabaster => "Light",
            Self::ProtonObsidian => "Obsidian",
            Self::TerminalZero => "Midnight",
        }
    }

    pub fn mode_tag(self) -> &'static str {
        match self {
            Self::CalInk => "DEFAULT",
            Self::CalAlabaster => "LIGHT",
            Self::ProtonObsidian => "VIOLET",
            Self::TerminalZero => "OLED",
        }
    }
}

/// Visual style applied to deleted messages (matches Illegalcord `deleteStyle`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteStyle {
    /// Native GPUI Danger Red text (`#F04747` / `#F23F43`) + subtle `[deleted]` badge.
    Text,
    /// Keeps original text readable and adds a Danger Red translucent highlight overlay.
    Overlay,
}

impl DeleteStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            DeleteStyle::Text => "text",
            DeleteStyle::Overlay => "overlay",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DeleteStyle::Text => "Red Text",
            DeleteStyle::Overlay => "Red Overlay",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "overlay" => DeleteStyle::Overlay,
            _ => DeleteStyle::Text,
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            DeleteStyle::Text => DeleteStyle::Overlay,
            DeleteStyle::Overlay => DeleteStyle::Text,
        }
    }
}

/// Target platform reported in Discord `SuperProperties` (`PlatformSpoofer`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpoofPlatform {
    Desktop,
    Web,
    Android,
    Ios,
    Xbox,
    PlayStation,
    Vr,
}

impl SpoofPlatform {
    pub const ALL: [SpoofPlatform; 7] = [
        SpoofPlatform::Desktop,
        SpoofPlatform::Web,
        SpoofPlatform::Android,
        SpoofPlatform::Ios,
        SpoofPlatform::Xbox,
        SpoofPlatform::PlayStation,
        SpoofPlatform::Vr,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Web => "web",
            Self::Android => "android",
            Self::Ios => "ios",
            Self::Xbox => "xbox",
            Self::PlayStation => "playstation",
            Self::Vr => "vr",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Web => "Web",
            Self::Android => "Android",
            Self::Ios => "iOS",
            Self::Xbox => "Xbox",
            Self::PlayStation => "PlayStation",
            Self::Vr => "VR",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "web" => Self::Web,
            "android" => Self::Android,
            "ios" => Self::Ios,
            "xbox" => Self::Xbox,
            "playstation" | "ps" | "ps5" => Self::PlayStation,
            "vr" | "quest" => Self::Vr,
            _ => Self::Desktop,
        }
    }
}

/// DNS provider preset for the Custom DNS plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DnsProvider {
    DnsSb,
    Quad9,
    Mullvad,
    Cloudflare,
    Google,
    Custom,
}

impl DnsProvider {
    pub const ALL: [DnsProvider; 6] = [
        DnsProvider::DnsSb,
        DnsProvider::Quad9,
        DnsProvider::Mullvad,
        DnsProvider::Cloudflare,
        DnsProvider::Google,
        DnsProvider::Custom,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::DnsSb => "dns_sb",
            Self::Quad9 => "quad9",
            Self::Mullvad => "mullvad",
            Self::Cloudflare => "cloudflare",
            Self::Google => "google",
            Self::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::DnsSb => "DNS.SB",
            Self::Quad9 => "Quad9",
            Self::Mullvad => "Mullvad",
            Self::Cloudflare => "Cloudflare",
            Self::Google => "Google",
            Self::Custom => "Custom",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "quad9" => Self::Quad9,
            "mullvad" => Self::Mullvad,
            "cloudflare" | "cf" => Self::Cloudflare,
            "google" => Self::Google,
            "custom" => Self::Custom,
            _ => Self::DnsSb,
        }
    }

    pub fn preset_v4(self) -> &'static [&'static str] {
        match self {
            Self::DnsSb => &["185.222.222.222", "45.11.45.11"],
            Self::Quad9 => &["9.9.9.9", "149.112.112.112"],
            Self::Mullvad => &["194.242.2.2", "194.242.2.3"],
            Self::Cloudflare => &["1.1.1.1", "1.0.0.1"],
            Self::Google => &["8.8.8.8", "8.8.4.4"],
            Self::Custom => &[],
        }
    }

    pub fn preset_v6(self) -> &'static [&'static str] {
        match self {
            Self::DnsSb => &["2a09::", "2a11::"],
            Self::Quad9 => &["2620:fe::fe", "2620:fe::9"],
            Self::Mullvad => &["2a07:e340::2", "2a07:e340::3"],
            Self::Cloudflare => &["2606:4700:4700::1111", "2606:4700:4700::1001"],
            Self::Google => &["2001:4860:4860::8888", "2001:4860:4860::8844"],
            Self::Custom => &[],
        }
    }

    pub fn doh_url(self) -> Option<&'static str> {
        match self {
            Self::DnsSb => Some("https://doh.dns.sb/dns-query"),
            Self::Quad9 => Some("https://dns.quad9.net/dns-query"),
            Self::Mullvad => Some("https://dns.mullvad.net/dns-query"),
            Self::Cloudflare => Some("https://1.1.1.1/dns-query"),
            Self::Google => Some("https://8.8.8.8/dns-query"),
            Self::Custom => None,
        }
    }
}

/// Target video codec preference for Better Screenshare.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    Auto = 0,
    H264 = 1,
    H265 = 2,
    Av1 = 3,
    Vp8 = 4,
    Vp9 = 5,
}

impl VideoCodec {
    pub const ALL: [Self; 6] = [
        Self::Auto,
        Self::H264,
        Self::H265,
        Self::Av1,
        Self::Vp8,
        Self::Vp9,
    ];

    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::H264,
            2 => Self::H265,
            3 => Self::Av1,
            4 => Self::Vp8,
            5 => Self::Vp9,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::H264 => "h264",
            Self::H265 => "h265",
            Self::Av1 => "av1",
            Self::Vp8 => "vp8",
            Self::Vp9 => "vp9",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::H264 => "H264",
            Self::H265 => "H265",
            Self::Av1 => "AV1",
            Self::Vp8 => "VP8",
            Self::Vp9 => "VP9",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "h264" | "avc" => Self::H264,
            "h265" | "hevc" => Self::H265,
            "av1" | "av1x" => Self::Av1,
            "vp8" => Self::Vp8,
            "vp9" => Self::Vp9,
            _ => Self::Auto,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeetcordConfig {
    // Control Plane UI & Updater
    pub ui_theme: UiTheme,
    pub ui_compact: bool,
    /// Custom GPUI font family for Leetcord Settings (empty = Discord default `gg sans`).
    pub ui_font: String,
    /// UI text scale percentage (`85..=130`, default `100`).
    pub ui_font_scale_pct: u16,
    pub auto_update: bool,
    pub check_updates_on_start: bool,
    pub backup_include_msglog: bool,

    // Phoenix Stereo plugin + DSP suite
    pub stereo_enabled: bool,
    /// Target Opus bitrate (kbps) for voice calls: `0` = Auto (follow Discord channel slider),
    /// otherwise manual `64..=510` (default `320`).
    pub stereo_bitrate_kbps: u32,
    pub stereo_gain_db: i16,
    pub stereo_cbr: bool,
    pub stereo_celt: bool,
    pub stereo_music: bool,
    pub stereo_fullband: bool,
    pub stereo_disable_dtx: bool,
    pub stereo_apm_guard: bool,
    pub stereo_width: u16,
    pub stereo_balance: i16,
    pub stereo_haas_ms: u8,
    pub stereo_eq_bass_db: i8,
    pub stereo_eq_mid_db: i8,
    pub stereo_eq_treble_db: i8,
    pub stereo_gate_db: i16,
    pub stereo_swap_lr: bool,
    pub stereo_hpf: bool,
    pub stereo_compressor: bool,
    pub stereo_hard_clip: bool,
    /// Enable true 48 kHz stereo playback during Discord's Mic Test (loopback).
    pub stereo_mic_test: bool,
    /// Enable true 48 kHz 2ch stereo Ogg/Opus encoding for Discord Voice Messages.
    pub stereo_voice_messages: bool,
    /// Target Opus bitrate (kbps) for stereo Voice Messages (`64..=510`, default `128`).
    pub stereo_voice_message_bitrate_kbps: u32,

    // Message Logger plugin (Illegalcord parity + disk persistence)
    pub msglog_enabled: bool,
    pub msglog_delete_style: DeleteStyle,
    pub msglog_log_deletes: bool,
    pub msglog_collapse_deleted: bool,
    pub msglog_log_edits: bool,
    pub msglog_log_deleted_attachments: bool,
    pub msglog_inline_edits: bool,
    pub msglog_show_edit_diffs: bool,
    pub msglog_separated_diffs: bool,
    pub msglog_ignore_bots: bool,
    pub msglog_ignore_self: bool,
    pub msglog_ignore_self_edits: bool,
    /// Comma-separated Discord snowflake IDs (editable in `leetcord_config.ini`).
    pub msglog_ignore_users: String,
    pub msglog_ignore_channels: String,
    pub msglog_ignore_guilds: String,
    /// Auto-populated from Gateway `READY` so `ignore_self` works even on attach-after-login.
    pub msglog_cached_self_id: String,

    // Built-in Plugin: Silent Typing
    pub silent_typing_enabled: bool,
    pub silent_typing_default_hidden: bool,
    pub silent_typing_hide_others: bool,
    pub silent_typing_channels: String,

    // Built-in Plugin: No Telemetry
    pub no_telemetry_enabled: bool,
    pub no_telemetry_block_science: bool,
    pub no_telemetry_block_metrics: bool,
    pub no_telemetry_block_sentry: bool,

    // Built-in Plugin: Platform Spoofer
    pub platform_spoofer_enabled: bool,
    pub platform_spoofer_target: SpoofPlatform,

    // Built-in Plugin: Fake Mute & Deafen
    pub fake_voice_enabled: bool,
    pub fake_voice_mute: bool,
    pub fake_voice_deafen: bool,
    pub fake_voice_auto_mute: bool,
    pub fake_voice_video: bool,

    // Built-in Plugin: Silent Call
    pub silent_call_enabled: bool,
    pub silent_call_group: bool,
    pub silent_call_dm: bool,

    // Built-in Plugin: Follow User
    pub follow_user_enabled: bool,
    pub follow_user_target_id: String,
    pub follow_user_execute_on_follow: bool,
    pub follow_user_only_manual: bool,
    pub follow_user_follow_leave: bool,
    pub follow_user_auto_move_back: bool,

    // Built-in Plugin: Proxy
    pub proxy_enabled: bool,
    pub proxy_url: String,
    pub proxy_bypass_local: bool,

    // Built-in Plugin: Custom DNS
    pub custom_dns_enabled: bool,
    pub custom_dns_provider: DnsProvider,
    pub custom_dns_v4_primary: String,
    pub custom_dns_v4_secondary: String,
    pub custom_dns_v6_primary: String,
    pub custom_dns_v6_secondary: String,
    pub custom_dns_fallback_system: bool,
    pub custom_dns_cache_minutes: u32,

    // Built-in Plugin: Stereo Screenshare Audio
    pub ss_stereo_enabled: bool,
    /// `0` = Native (leave Discord's bitrate untouched), otherwise target kbps (`64..=510`).
    pub ss_stereo_bitrate_kbps: u32,
    pub ss_stereo_cbr: bool,
    pub ss_stereo_celt: bool,
    pub ss_stereo_music: bool,
    pub ss_stereo_fullband: bool,
    pub ss_stereo_disable_dtx: bool,
    pub ss_stereo_disable_fec: bool,
    /// Soft-limited stream gain trim (`-6..=12` dB, default `0`).
    pub ss_stereo_gain_db: i8,
    /// Mid/Side stereo width percentage (`50..=150`, default `100`).
    pub ss_stereo_width: u16,

    // Built-in Plugin: Better Screenshare [DEV LAB]
    pub bs_enabled: bool,
    pub bs_res_enabled: bool,
    pub bs_width: u32,
    pub bs_height: u32,
    pub bs_fps_enabled: bool,
    pub bs_fps: u32,
    pub bs_vbitrate_enabled: bool,
    pub bs_vbitrate_kbps: u32,
    /// Audio bitrate override (automatically disabled when `ss_stereo_enabled == true`).
    pub bs_abitrate_enabled: bool,
    pub bs_abitrate_kbps: u32,
    pub bs_keyframe_enabled: bool,
    pub bs_keyframe_ms: u32,
    pub bs_codec: VideoCodec,
    pub bs_hdr_enabled: bool,
    pub bs_audio_src_enabled: bool,
    pub bs_audio_src_pid: u32,
    pub bs_audio_loopback: bool,
    /// Dev Lab bitmask of active interception methods (`M1..M7`).
    pub bs_dev_methods_mask: u32,
    pub bs_dev_verbose_log: bool,

    // External Native DLL Plugins (`plugins/*.dll`)
    pub external_plugins_enabled: bool,
}

impl Default for LeetcordConfig {
    fn default() -> Self {
        Self {
            ui_theme: UiTheme::CalInk,
            ui_compact: false,
            ui_font: String::new(),
            ui_font_scale_pct: 100,
            auto_update: true,
            check_updates_on_start: true,
            backup_include_msglog: true,

            stereo_enabled: true,
            stereo_bitrate_kbps: 320,
            stereo_gain_db: 0,
            stereo_cbr: true,
            stereo_celt: true,
            stereo_music: true,
            stereo_fullband: true,
            stereo_disable_dtx: true,
            stereo_apm_guard: true,
            stereo_width: 100,
            stereo_balance: 0,
            stereo_haas_ms: 0,
            stereo_eq_bass_db: 0,
            stereo_eq_mid_db: 0,
            stereo_eq_treble_db: 0,
            stereo_gate_db: GATE_OFF_DB,
            stereo_swap_lr: false,
            stereo_hpf: false,
            stereo_compressor: false,
            stereo_hard_clip: false,
            stereo_mic_test: true,
            stereo_voice_messages: true,
            stereo_voice_message_bitrate_kbps: 128,

            msglog_enabled: true,
            msglog_delete_style: DeleteStyle::Text,
            msglog_log_deletes: true,
            msglog_collapse_deleted: false,
            msglog_log_edits: true,
            msglog_log_deleted_attachments: true,
            msglog_inline_edits: true,
            msglog_show_edit_diffs: true,
            msglog_separated_diffs: true,
            msglog_ignore_bots: true,
            msglog_ignore_self: false,
            msglog_ignore_self_edits: false,
            msglog_ignore_users: String::new(),
            msglog_ignore_channels: String::new(),
            msglog_ignore_guilds: String::new(),
            msglog_cached_self_id: String::new(),

            silent_typing_enabled: true,
            silent_typing_default_hidden: true,
            silent_typing_hide_others: false,
            silent_typing_channels: String::new(),

            no_telemetry_enabled: true,
            no_telemetry_block_science: true,
            no_telemetry_block_metrics: true,
            no_telemetry_block_sentry: true,

            platform_spoofer_enabled: false,
            platform_spoofer_target: SpoofPlatform::Desktop,

            fake_voice_enabled: false,
            fake_voice_mute: false,
            fake_voice_deafen: false,
            fake_voice_auto_mute: true,
            fake_voice_video: false,

            silent_call_enabled: false,
            silent_call_group: true,
            silent_call_dm: true,

            follow_user_enabled: false,
            follow_user_target_id: String::new(),
            follow_user_execute_on_follow: true,
            follow_user_only_manual: false,
            follow_user_follow_leave: false,
            follow_user_auto_move_back: false,

            proxy_enabled: false,
            proxy_url: String::new(),
            proxy_bypass_local: true,

            custom_dns_enabled: false,
            custom_dns_provider: DnsProvider::DnsSb,
            custom_dns_v4_primary: String::new(),
            custom_dns_v4_secondary: String::new(),
            custom_dns_v6_primary: String::new(),
            custom_dns_v6_secondary: String::new(),
            custom_dns_fallback_system: true,
            custom_dns_cache_minutes: 15,

            ss_stereo_enabled: true,
            ss_stereo_bitrate_kbps: 320,
            ss_stereo_cbr: true,
            ss_stereo_celt: true,
            ss_stereo_music: true,
            ss_stereo_fullband: true,
            ss_stereo_disable_dtx: true,
            ss_stereo_disable_fec: false,
            ss_stereo_gain_db: 0,
            ss_stereo_width: 100,

            bs_enabled: false,
            bs_res_enabled: true,
            bs_width: 1920,
            bs_height: 1080,
            bs_fps_enabled: true,
            bs_fps: 60,
            bs_vbitrate_enabled: true,
            bs_vbitrate_kbps: 10_000,
            bs_abitrate_enabled: false,
            bs_abitrate_kbps: 192,
            bs_keyframe_enabled: false,
            bs_keyframe_ms: 2000,
            bs_codec: VideoCodec::Auto,
            bs_hdr_enabled: false,
            bs_audio_src_enabled: false,
            bs_audio_src_pid: 0,
            bs_audio_loopback: true,
            bs_dev_methods_mask: 0x7F,
            bs_dev_verbose_log: true,

            external_plugins_enabled: true,
        }
    }
}

impl LeetcordConfig {
    pub fn to_ini(&self) -> String {
        let clean = |s: &str| s.replace(['\r', '\n'], "");
        format!(
            "# Leetcord Configuration (by 99f9 - https://github.com/99f9/leetcord)\n\
             ui_theme={}\n\
             ui_compact={}\n\
             ui_font={}\n\
             ui_font_scale_pct={}\n\
             auto_update={}\n\
             check_updates_on_start={}\n\
             backup_include_msglog={}\n\
             stereo_enabled={}\n\
             stereo_bitrate_kbps={}\n\
             stereo_gain_db={}\n\
             stereo_cbr={}\n\
             stereo_celt={}\n\
             stereo_music={}\n\
             stereo_fullband={}\n\
             stereo_disable_dtx={}\n\
             stereo_apm_guard={}\n\
             stereo_width={}\n\
             stereo_balance={}\n\
             stereo_haas_ms={}\n\
             stereo_eq_bass_db={}\n\
             stereo_eq_mid_db={}\n\
             stereo_eq_treble_db={}\n\
             stereo_gate_db={}\n\
             stereo_swap_lr={}\n\
             stereo_hpf={}\n\
             stereo_compressor={}\n\
             stereo_hard_clip={}\n\
             stereo_mic_test={}\n\
             stereo_voice_messages={}\n\
             stereo_voice_message_bitrate_kbps={}\n\
             msglog_enabled={}\n\
             msglog_delete_style={}\n\
             msglog_log_deletes={}\n\
             msglog_collapse_deleted={}\n\
             msglog_log_edits={}\n\
             msglog_log_deleted_attachments={}\n\
             msglog_inline_edits={}\n\
             msglog_show_edit_diffs={}\n\
             msglog_separated_diffs={}\n\
             msglog_ignore_bots={}\n\
             msglog_ignore_self={}\n\
             msglog_ignore_self_edits={}\n\
             msglog_ignore_users={}\n\
             msglog_ignore_channels={}\n\
             msglog_ignore_guilds={}\n\
             msglog_cached_self_id={}\n\
             silent_typing_enabled={}\n\
             silent_typing_default_hidden={}\n\
             silent_typing_hide_others={}\n\
             silent_typing_channels={}\n\
             no_telemetry_enabled={}\n\
             no_telemetry_block_science={}\n\
             no_telemetry_block_metrics={}\n\
             no_telemetry_block_sentry={}\n\
             platform_spoofer_enabled={}\n\
             platform_spoofer_target={}\n\
             fake_voice_enabled={}\n\
             fake_voice_mute={}\n\
             fake_voice_deafen={}\n\
             fake_voice_auto_mute={}\n\
             fake_voice_video={}\n\
             silent_call_enabled={}\n\
             silent_call_group={}\n\
             silent_call_dm={}\n\
             follow_user_enabled={}\n\
             follow_user_target_id={}\n\
             follow_user_execute_on_follow={}\n\
             follow_user_only_manual={}\n\
             follow_user_follow_leave={}\n\
             follow_user_auto_move_back={}\n\
             proxy_enabled={}\n\
             proxy_url={}\n\
             proxy_bypass_local={}\n\
             custom_dns_enabled={}\n\
             custom_dns_provider={}\n\
             custom_dns_v4_primary={}\n\
             custom_dns_v4_secondary={}\n\
             custom_dns_v6_primary={}\n\
             custom_dns_v6_secondary={}\n\
             custom_dns_fallback_system={}\n\
             custom_dns_cache_minutes={}\n\
             ss_stereo_enabled={}\n\
             ss_stereo_bitrate_kbps={}\n\
             ss_stereo_cbr={}\n\
             ss_stereo_celt={}\n\
             ss_stereo_music={}\n\
             ss_stereo_fullband={}\n\
             ss_stereo_disable_dtx={}\n\
             ss_stereo_disable_fec={}\n\
             ss_stereo_gain_db={}\n\
             ss_stereo_width={}\n\
             bs_enabled={}\n\
             bs_res_enabled={}\n\
             bs_width={}\n\
             bs_height={}\n\
             bs_fps_enabled={}\n\
             bs_fps={}\n\
             bs_vbitrate_enabled={}\n\
             bs_vbitrate_kbps={}\n\
             bs_abitrate_enabled={}\n\
             bs_abitrate_kbps={}\n\
             bs_keyframe_enabled={}\n\
             bs_keyframe_ms={}\n\
             bs_codec={}\n\
             bs_hdr_enabled={}\n\
             bs_audio_src_enabled={}\n\
             bs_audio_src_pid={}\n\
             bs_audio_loopback={}\n\
             bs_dev_methods_mask={}\n\
             bs_dev_verbose_log={}\n\
             external_plugins_enabled={}\n",
            self.ui_theme.as_str(),
            self.ui_compact,
            clean(&self.ui_font),
            self.ui_font_scale_pct.clamp(MIN_FONT_SCALE_PCT, MAX_FONT_SCALE_PCT),
            self.auto_update,
            self.check_updates_on_start,
            self.backup_include_msglog,
            self.stereo_enabled,
            if self.stereo_bitrate_kbps == 0 {
                0
            } else {
                self.stereo_bitrate_kbps.clamp(64, 510)
            },
            self.stereo_gain_db.clamp(MIN_GAIN_DB, MAX_GAIN_DB),
            self.stereo_cbr,
            self.stereo_celt,
            self.stereo_music,
            self.stereo_fullband,
            self.stereo_disable_dtx,
            self.stereo_apm_guard,
            self.stereo_width.min(200),
            self.stereo_balance.clamp(-100, 100),
            self.stereo_haas_ms.min(MAX_HAAS_MS),
            self.stereo_eq_bass_db.clamp(MIN_EQ_DB, MAX_EQ_DB),
            self.stereo_eq_mid_db.clamp(MIN_EQ_DB, MAX_EQ_DB),
            self.stereo_eq_treble_db.clamp(MIN_EQ_DB, MAX_EQ_DB),
            self.stereo_gate_db.clamp(GATE_OFF_DB, -15),
            self.stereo_swap_lr,
            self.stereo_hpf,
            self.stereo_compressor,
            self.stereo_hard_clip,
            self.stereo_mic_test,
            self.stereo_voice_messages,
            self.stereo_voice_message_bitrate_kbps.clamp(64, 510),
            self.msglog_enabled,
            self.msglog_delete_style.as_str(),
            self.msglog_log_deletes,
            self.msglog_collapse_deleted,
            self.msglog_log_edits,
            self.msglog_log_deleted_attachments,
            self.msglog_inline_edits,
            self.msglog_show_edit_diffs,
            self.msglog_separated_diffs,
            self.msglog_ignore_bots,
            self.msglog_ignore_self,
            self.msglog_ignore_self_edits,
            clean(&self.msglog_ignore_users),
            clean(&self.msglog_ignore_channels),
            clean(&self.msglog_ignore_guilds),
            clean(&self.msglog_cached_self_id),
            self.silent_typing_enabled,
            self.silent_typing_default_hidden,
            self.silent_typing_hide_others,
            clean(&self.silent_typing_channels),
            self.no_telemetry_enabled,
            self.no_telemetry_block_science,
            self.no_telemetry_block_metrics,
            self.no_telemetry_block_sentry,
            self.platform_spoofer_enabled,
            self.platform_spoofer_target.as_str(),
            self.fake_voice_enabled,
            self.fake_voice_mute,
            self.fake_voice_deafen,
            self.fake_voice_auto_mute,
            self.fake_voice_video,
            self.silent_call_enabled,
            self.silent_call_group,
            self.silent_call_dm,
            self.follow_user_enabled,
            clean(&self.follow_user_target_id),
            self.follow_user_execute_on_follow,
            self.follow_user_only_manual,
            self.follow_user_follow_leave,
            self.follow_user_auto_move_back,
            self.proxy_enabled,
            clean(&self.proxy_url),
            self.proxy_bypass_local,
            self.custom_dns_enabled,
            self.custom_dns_provider.as_str(),
            clean(&self.custom_dns_v4_primary),
            clean(&self.custom_dns_v4_secondary),
            clean(&self.custom_dns_v6_primary),
            clean(&self.custom_dns_v6_secondary),
            self.custom_dns_fallback_system,
            self.custom_dns_cache_minutes.clamp(1, 120),
            self.ss_stereo_enabled,
            if self.ss_stereo_bitrate_kbps == 0 {
                0
            } else {
                self.ss_stereo_bitrate_kbps.clamp(64, 510)
            },
            self.ss_stereo_cbr,
            self.ss_stereo_celt,
            self.ss_stereo_music,
            self.ss_stereo_fullband,
            self.ss_stereo_disable_dtx,
            self.ss_stereo_disable_fec,
            self.ss_stereo_gain_db.clamp(-6, 12),
            self.ss_stereo_width.clamp(50, 150),
            self.bs_enabled,
            self.bs_res_enabled,
            self.bs_width.clamp(320, 7680),
            self.bs_height.clamp(180, 4320),
            self.bs_fps_enabled,
            self.bs_fps.clamp(15, 240),
            self.bs_vbitrate_enabled,
            self.bs_vbitrate_kbps.clamp(500, 30_000),
            self.bs_abitrate_enabled,
            self.bs_abitrate_kbps.clamp(64, 510),
            self.bs_keyframe_enabled,
            self.bs_keyframe_ms.min(30_000),
            self.bs_codec.as_str(),
            self.bs_hdr_enabled,
            self.bs_audio_src_enabled,
            self.bs_audio_src_pid,
            self.bs_audio_loopback,
            self.bs_dev_methods_mask & 0x7F,
            self.bs_dev_verbose_log,
            self.external_plugins_enabled,
        )
    }

    pub fn from_ini(text: &str) -> Self {
        let text = text.trim_start_matches('\u{feff}');
        let mut cfg = Self::default();
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                let as_bool = matches!(val, "1" | "true" | "yes" | "on");
                match key {
                    "ui_theme" => cfg.ui_theme = UiTheme::from_str(val),
                    "ui_compact" => cfg.ui_compact = as_bool,
                    "ui_font" => cfg.ui_font = val.to_string(),
                    "ui_font_scale_pct" => {
                        if let Ok(n) = val.parse::<u16>() {
                            cfg.ui_font_scale_pct =
                                n.clamp(MIN_FONT_SCALE_PCT, MAX_FONT_SCALE_PCT);
                        }
                    }
                    "auto_update" => cfg.auto_update = as_bool,
                    "check_updates_on_start" => cfg.check_updates_on_start = as_bool,
                    "backup_include_msglog" => cfg.backup_include_msglog = as_bool,

                    "stereo_enabled" => cfg.stereo_enabled = as_bool,
                    "stereo_bitrate_kbps" => {
                        if let Ok(n) = val.parse::<u32>() {
                            cfg.stereo_bitrate_kbps = if n == 0 { 0 } else { n.clamp(64, 510) };
                        }
                    }
                    "stereo_gain_db" => {
                        if let Ok(n) = val.parse::<i16>() {
                            cfg.stereo_gain_db = n.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
                        }
                    }
                    "stereo_cbr" => cfg.stereo_cbr = as_bool,
                    "stereo_celt" => cfg.stereo_celt = as_bool,
                    "stereo_music" => cfg.stereo_music = as_bool,
                    "stereo_fullband" => cfg.stereo_fullband = as_bool,
                    "stereo_disable_dtx" => cfg.stereo_disable_dtx = as_bool,
                    "stereo_apm_guard" => cfg.stereo_apm_guard = as_bool,
                    "stereo_width" => {
                        if let Ok(n) = val.parse::<u16>() {
                            cfg.stereo_width = n.min(200);
                        }
                    }
                    "stereo_balance" => {
                        if let Ok(n) = val.parse::<i16>() {
                            cfg.stereo_balance = n.clamp(-100, 100);
                        }
                    }
                    "stereo_haas_ms" => {
                        if let Ok(n) = val.parse::<u8>() {
                            cfg.stereo_haas_ms = n.min(MAX_HAAS_MS);
                        }
                    }
                    "stereo_eq_bass_db" => {
                        if let Ok(n) = val.parse::<i8>() {
                            cfg.stereo_eq_bass_db = n.clamp(MIN_EQ_DB, MAX_EQ_DB);
                        }
                    }
                    "stereo_eq_mid_db" => {
                        if let Ok(n) = val.parse::<i8>() {
                            cfg.stereo_eq_mid_db = n.clamp(MIN_EQ_DB, MAX_EQ_DB);
                        }
                    }
                    "stereo_eq_treble_db" => {
                        if let Ok(n) = val.parse::<i8>() {
                            cfg.stereo_eq_treble_db = n.clamp(MIN_EQ_DB, MAX_EQ_DB);
                        }
                    }
                    "stereo_gate_db" => {
                        if let Ok(n) = val.parse::<i16>() {
                            cfg.stereo_gate_db = n.clamp(GATE_OFF_DB, -15);
                        }
                    }
                    "stereo_swap_lr" => cfg.stereo_swap_lr = as_bool,
                    "stereo_hpf" => cfg.stereo_hpf = as_bool,
                    "stereo_compressor" => cfg.stereo_compressor = as_bool,
                    "stereo_hard_clip" => cfg.stereo_hard_clip = as_bool,
                    "stereo_mic_test" => cfg.stereo_mic_test = as_bool,
                    "stereo_voice_messages" => cfg.stereo_voice_messages = as_bool,
                    "stereo_voice_message_bitrate_kbps" => {
                        if let Ok(n) = val.parse::<u32>() {
                            cfg.stereo_voice_message_bitrate_kbps = n.clamp(64, 510);
                        }
                    }

                    "msglog_enabled" => cfg.msglog_enabled = as_bool,
                    "msglog_delete_style" => cfg.msglog_delete_style = DeleteStyle::from_str(val),
                    // Backwards compatibility with early v1.0.0 keys:
                    "msglog_red_deleted" => {
                        cfg.msglog_delete_style = if as_bool {
                            DeleteStyle::Text
                        } else {
                            DeleteStyle::Overlay
                        };
                    }
                    "msglog_show_edits" => cfg.msglog_inline_edits = as_bool,

                    "msglog_log_deletes" => cfg.msglog_log_deletes = as_bool,
                    "msglog_collapse_deleted" => cfg.msglog_collapse_deleted = as_bool,
                    "msglog_log_edits" => cfg.msglog_log_edits = as_bool,
                    "msglog_log_deleted_attachments" => {
                        cfg.msglog_log_deleted_attachments = as_bool
                    }
                    "msglog_inline_edits" => cfg.msglog_inline_edits = as_bool,
                    "msglog_show_edit_diffs" => cfg.msglog_show_edit_diffs = as_bool,
                    "msglog_separated_diffs" => cfg.msglog_separated_diffs = as_bool,
                    "msglog_ignore_bots" => cfg.msglog_ignore_bots = as_bool,
                    "msglog_ignore_self" => cfg.msglog_ignore_self = as_bool,
                    "msglog_ignore_self_edits" => cfg.msglog_ignore_self_edits = as_bool,
                    "msglog_ignore_users" => cfg.msglog_ignore_users = val.to_string(),
                    "msglog_ignore_channels" => cfg.msglog_ignore_channels = val.to_string(),
                    "msglog_ignore_guilds" => cfg.msglog_ignore_guilds = val.to_string(),
                    "msglog_cached_self_id" => cfg.msglog_cached_self_id = val.to_string(),

                    "silent_typing_enabled" => cfg.silent_typing_enabled = as_bool,
                    "silent_typing_default_hidden" => cfg.silent_typing_default_hidden = as_bool,
                    "silent_typing_hide_others" => cfg.silent_typing_hide_others = as_bool,
                    "silent_typing_channels" => cfg.silent_typing_channels = val.to_string(),

                    "no_telemetry_enabled" => cfg.no_telemetry_enabled = as_bool,
                    "no_telemetry_block_science" => cfg.no_telemetry_block_science = as_bool,
                    "no_telemetry_block_metrics" => cfg.no_telemetry_block_metrics = as_bool,
                    "no_telemetry_block_sentry" => cfg.no_telemetry_block_sentry = as_bool,

                    "platform_spoofer_enabled" => cfg.platform_spoofer_enabled = as_bool,
                    "platform_spoofer_target" => {
                        cfg.platform_spoofer_target = SpoofPlatform::from_str(val)
                    }

                    "fake_voice_enabled" => cfg.fake_voice_enabled = as_bool,
                    "fake_voice_mute" => cfg.fake_voice_mute = as_bool,
                    "fake_voice_deafen" => cfg.fake_voice_deafen = as_bool,
                    "fake_voice_auto_mute" => cfg.fake_voice_auto_mute = as_bool,
                    "fake_voice_video" => cfg.fake_voice_video = as_bool,

                    "silent_call_enabled" => cfg.silent_call_enabled = as_bool,
                    "silent_call_group" => cfg.silent_call_group = as_bool,
                    "silent_call_dm" => cfg.silent_call_dm = as_bool,

                    "follow_user_enabled" => cfg.follow_user_enabled = as_bool,
                    "follow_user_target_id" => cfg.follow_user_target_id = val.to_string(),
                    "follow_user_execute_on_follow" => cfg.follow_user_execute_on_follow = as_bool,
                    "follow_user_only_manual" => cfg.follow_user_only_manual = as_bool,
                    "follow_user_follow_leave" => cfg.follow_user_follow_leave = as_bool,
                    "follow_user_auto_move_back" => cfg.follow_user_auto_move_back = as_bool,

                    "proxy_enabled" => cfg.proxy_enabled = as_bool,
                    "proxy_url" => cfg.proxy_url = val.to_string(),
                    "proxy_bypass_local" => cfg.proxy_bypass_local = as_bool,

                    "custom_dns_enabled" => cfg.custom_dns_enabled = as_bool,
                    "custom_dns_provider" => cfg.custom_dns_provider = DnsProvider::from_str(val),
                    "custom_dns_v4_primary" => cfg.custom_dns_v4_primary = val.to_string(),
                    "custom_dns_v4_secondary" => cfg.custom_dns_v4_secondary = val.to_string(),
                    "custom_dns_v6_primary" => cfg.custom_dns_v6_primary = val.to_string(),
                    "custom_dns_v6_secondary" => cfg.custom_dns_v6_secondary = val.to_string(),
                    "custom_dns_fallback_system" => cfg.custom_dns_fallback_system = as_bool,
                    "custom_dns_cache_minutes" => {
                        if let Ok(n) = val.parse::<u32>() {
                            cfg.custom_dns_cache_minutes = n.clamp(1, 120);
                        }
                    }

                    "ss_stereo_enabled" => cfg.ss_stereo_enabled = as_bool,
                    "ss_stereo_bitrate_kbps" => {
                        if let Ok(n) = val.parse::<u32>() {
                            cfg.ss_stereo_bitrate_kbps = if n == 0 { 0 } else { n.clamp(64, 510) };
                        }
                    }
                    "ss_stereo_cbr" => cfg.ss_stereo_cbr = as_bool,
                    "ss_stereo_celt" => cfg.ss_stereo_celt = as_bool,
                    "ss_stereo_music" => cfg.ss_stereo_music = as_bool,
                    "ss_stereo_fullband" => cfg.ss_stereo_fullband = as_bool,
                    "ss_stereo_disable_dtx" => cfg.ss_stereo_disable_dtx = as_bool,
                    "ss_stereo_disable_fec" => cfg.ss_stereo_disable_fec = as_bool,
                    "ss_stereo_gain_db" => {
                        if let Ok(n) = val.parse::<i8>() {
                            cfg.ss_stereo_gain_db = n.clamp(-6, 12);
                        }
                    }
                    "ss_stereo_width" => {
                        if let Ok(n) = val.parse::<u16>() {
                            cfg.ss_stereo_width = n.clamp(50, 150);
                        }
                    }

                    "bs_enabled" => cfg.bs_enabled = as_bool,
                    "bs_res_enabled" => cfg.bs_res_enabled = as_bool,
                    "bs_width" => {
                        if let Ok(n) = val.parse::<u32>() {
                            cfg.bs_width = n.clamp(320, 7680);
                        }
                    }
                    "bs_height" => {
                        if let Ok(n) = val.parse::<u32>() {
                            cfg.bs_height = n.clamp(180, 4320);
                        }
                    }
                    "bs_fps_enabled" => cfg.bs_fps_enabled = as_bool,
                    "bs_fps" => {
                        if let Ok(n) = val.parse::<u32>() {
                            cfg.bs_fps = n.clamp(15, 240);
                        }
                    }
                    "bs_vbitrate_enabled" => cfg.bs_vbitrate_enabled = as_bool,
                    "bs_vbitrate_kbps" => {
                        if let Ok(n) = val.parse::<u32>() {
                            cfg.bs_vbitrate_kbps = n.clamp(500, 30_000);
                        }
                    }
                    "bs_abitrate_enabled" => cfg.bs_abitrate_enabled = as_bool,
                    "bs_abitrate_kbps" => {
                        if let Ok(n) = val.parse::<u32>() {
                            cfg.bs_abitrate_kbps = n.clamp(64, 510);
                        }
                    }
                    "bs_keyframe_enabled" => cfg.bs_keyframe_enabled = as_bool,
                    "bs_keyframe_ms" => {
                        if let Ok(n) = val.parse::<u32>() {
                            cfg.bs_keyframe_ms = n.min(30_000);
                        }
                    }
                    "bs_codec" => cfg.bs_codec = VideoCodec::from_str(val),
                    "bs_hdr_enabled" => cfg.bs_hdr_enabled = as_bool,
                    "bs_audio_src_enabled" => cfg.bs_audio_src_enabled = as_bool,
                    "bs_audio_src_pid" => {
                        if let Ok(n) = val.parse::<u32>() {
                            cfg.bs_audio_src_pid = n;
                        }
                    }
                    "bs_audio_loopback" => cfg.bs_audio_loopback = as_bool,
                    "bs_dev_methods_mask" => {
                        if let Ok(n) = val.parse::<u32>() {
                            cfg.bs_dev_methods_mask = n & 0x7F;
                        }
                    }
                    "bs_dev_verbose_log" => cfg.bs_dev_verbose_log = as_bool,

                    "external_plugins_enabled" => cfg.external_plugins_enabled = as_bool,
                    _ => {}
                }
            }
        }
        if !cfg.msglog_show_edit_diffs {
            cfg.msglog_separated_diffs = false;
        }
        cfg
    }
}

/// Checks if `needle` snowflake appears in a comma/whitespace-separated ignore list.
pub fn id_in_csv(csv: &str, needle: &str) -> bool {
    if needle.is_empty() || csv.is_empty() {
        return false;
    }
    csv.split(|c: char| c == ',' || c.is_whitespace())
        .any(|tok| !tok.is_empty() && tok == needle)
}

static CONFIG_PATH: OnceLock<PathBuf> = OnceLock::new();
static CONFIG_STATE: OnceLock<Mutex<LeetcordConfig>> = OnceLock::new();

pub fn init(config_path: PathBuf) -> LeetcordConfig {
    let _ = CONFIG_PATH.set(config_path.clone());
    let loaded = fs::read_to_string(&config_path)
        .map(|s| LeetcordConfig::from_ini(&s))
        .unwrap_or_default();
    if !config_path.exists() {
        let _ = fs::write(&config_path, loaded.to_ini());
    }
    let lock = CONFIG_STATE.get_or_init(|| Mutex::new(loaded.clone()));
    if let Ok(mut g) = lock.lock() {
        *g = loaded.clone();
    }
    loaded
}

pub fn config_path() -> Option<PathBuf> {
    CONFIG_PATH.get().cloned()
}

pub fn backups_dir() -> PathBuf {
    CONFIG_PATH
        .get()
        .and_then(|p| p.parent())
        .map(|d| d.join("backups"))
        .unwrap_or_else(|| PathBuf::from("backups"))
}

pub fn get() -> LeetcordConfig {
    CONFIG_STATE
        .get_or_init(|| Mutex::new(LeetcordConfig::default()))
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn replace(next_cfg: LeetcordConfig) -> LeetcordConfig {
    update(|c| *c = next_cfg)
}

pub fn reset_defaults() -> LeetcordConfig {
    let keep_self = get().msglog_cached_self_id;
    let mut def = LeetcordConfig::default();
    def.msglog_cached_self_id = keep_self;
    replace(def)
}

pub fn update<F: FnOnce(&mut LeetcordConfig)>(f: F) -> LeetcordConfig {
    let lock = CONFIG_STATE.get_or_init(|| Mutex::new(LeetcordConfig::default()));
    let next = {
        let mut g = lock.lock().unwrap();
        f(&mut g);
        g.stereo_gain_db = g.stereo_gain_db.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
        if g.stereo_bitrate_kbps != 0 {
            g.stereo_bitrate_kbps = g.stereo_bitrate_kbps.clamp(64, 510);
        }
        if !g.msglog_show_edit_diffs {
            g.msglog_separated_diffs = false;
        }
        g.clone()
    };
    if let Some(p) = CONFIG_PATH.get() {
        let _ = fs::write(p, next.to_ini());
    }
    next
}

// ============================================================================
// Backup & Restore Engine (Snapshots + Desktop Export + Clipboard Import/Export)
// ============================================================================

#[derive(Clone, Debug)]
pub struct BackupInfo {
    pub filename: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub has_msglog: bool,
}

#[repr(C)]
struct SystemTimeWin {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(st: *mut SystemTimeWin);
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
    fn GlobalLock(hmem: *mut c_void) -> *mut c_void;
    fn GlobalUnlock(hmem: *mut c_void) -> i32;
    fn GlobalFree(hmem: *mut c_void) -> *mut c_void;
}

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(hwnd: isize) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, hmem: *mut c_void) -> *mut c_void;
    fn GetClipboardData(format: u32) -> *mut c_void;
}

pub fn local_timestamp_compact() -> String {
    let mut st = SystemTimeWin {
        year: 2026,
        month: 1,
        day_of_week: 0,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        st.year, st.month, st.day, st.hour, st.minute, st.second
    )
}

pub fn local_time_hms() -> String {
    let mut st = SystemTimeWin {
        year: 2026,
        month: 1,
        day_of_week: 0,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe { GetLocalTime(&mut st) };
    format!("{:02}:{:02}:{:02}", st.hour, st.minute, st.second)
}

pub fn build_backup_bundle(cfg: &LeetcordConfig, msglog_text: Option<&str>) -> String {
    let mut out = String::new();
    out.push_str(BUNDLE_HEADER);
    out.push('\n');
    out.push_str(BUNDLE_CFG_MARK);
    out.push('\n');
    out.push_str(&cfg.to_ini());
    if let Some(logs) = msglog_text {
        if !logs.trim().is_empty() {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(BUNDLE_LOG_MARK);
            out.push('\n');
            out.push_str(logs);
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
    }
    out
}

pub fn parse_backup_bundle(raw: &str) -> Result<(LeetcordConfig, Option<String>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Backup data is empty".into());
    }
    if let Some(cfg_pos) = trimmed.find(BUNDLE_CFG_MARK) {
        let after_cfg = &trimmed[cfg_pos + BUNDLE_CFG_MARK.len()..];
        let (cfg_part, log_part) = if let Some(log_pos) = after_cfg.find(BUNDLE_LOG_MARK) {
            let c = &after_cfg[..log_pos];
            let l = after_cfg[log_pos + BUNDLE_LOG_MARK.len()..].trim_start_matches(['\r', '\n']);
            (c, Some(l.to_string()))
        } else {
            (after_cfg, None)
        };
        if !cfg_part.contains('=') {
            return Err("Backup contains no valid configuration keys".into());
        }
        return Ok((LeetcordConfig::from_ini(cfg_part), log_part));
    }

    // Fallback: allow restoring a raw `leetcord_config.ini` directly!
    if trimmed.contains("stereo_enabled=")
        || trimmed.contains("msglog_enabled=")
        || trimmed.contains("ui_theme=")
    {
        return Ok((LeetcordConfig::from_ini(trimmed), None));
    }

    Err("Unrecognized backup format (expected a Leetcord backup or leetcord_config.ini)".into())
}

pub fn create_backup(msglog_path: Option<&Path>, include_msglog: bool) -> Result<BackupInfo, String> {
    let dir = backups_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Could not create backups folder: {e}"))?;
    let cfg = get();
    let msglog_txt = if include_msglog {
        msglog_path.and_then(|p| fs::read_to_string(p).ok())
    } else {
        None
    };
    let has_msglog = msglog_txt.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false);
    let bundle = build_backup_bundle(&cfg, msglog_txt.as_deref());
    let filename = format!("leetcord-backup-{}.leetcord", local_timestamp_compact());
    let path = dir.join(&filename);
    fs::write(&path, bundle.as_bytes()).map_err(|e| format!("Failed writing backup: {e}"))?;
    Ok(BackupInfo {
        filename,
        path,
        size_bytes: bundle.len() as u64,
        has_msglog,
    })
}

pub fn export_backup_to_desktop(
    msglog_path: Option<&Path>,
    include_msglog: bool,
) -> Result<PathBuf, String> {
    let profile = std::env::var("USERPROFILE").map_err(|_| "USERPROFILE not set".to_string())?;
    let desktop = PathBuf::from(profile).join("Desktop");
    let cfg = get();
    let msglog_txt = if include_msglog {
        msglog_path.and_then(|p| fs::read_to_string(p).ok())
    } else {
        None
    };
    let bundle = build_backup_bundle(&cfg, msglog_txt.as_deref());
    let filename = format!("leetcord-backup-{}.leetcord", local_timestamp_compact());
    let out = desktop.join(filename);
    fs::write(&out, bundle.as_bytes()).map_err(|e| format!("Failed exporting to Desktop: {e}"))?;
    Ok(out)
}

pub fn list_backups() -> Vec<BackupInfo> {
    let dir = backups_dir();
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !fname.ends_with(".leetcord") && !fname.ends_with(".ini") {
            continue;
        }
        let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let has_msglog = fs::read_to_string(&path)
            .map(|s| s.contains(BUNDLE_LOG_MARK))
            .unwrap_or(false);
        items.push(BackupInfo {
            filename: fname.to_string(),
            path,
            size_bytes,
            has_msglog,
        });
    }
    items.sort_by(|a, b| b.filename.cmp(&a.filename));
    items.truncate(16);
    items
}

pub fn restore_backup_file(
    path: &Path,
    msglog_path: Option<&Path>,
) -> Result<(LeetcordConfig, bool), String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("Could not read backup: {e}"))?;
    restore_backup_from_str(&raw, msglog_path)
}

pub fn restore_backup_from_str(
    raw: &str,
    msglog_path: Option<&Path>,
) -> Result<(LeetcordConfig, bool), String> {
    let (parsed_cfg, parsed_logs) = parse_backup_bundle(raw)?;
    let applied = replace(parsed_cfg);
    let mut restored_logs = false;
    if let (Some(log_txt), Some(mp)) = (parsed_logs, msglog_path) {
        if fs::write(mp, log_txt.as_bytes()).is_ok() {
            restored_logs = true;
        }
    }
    Ok((applied, restored_logs))
}

pub fn delete_backup_file(path: &Path) -> Result<(), String> {
    fs::remove_file(path).map_err(|e| format!("Failed deleting backup: {e}"))
}

pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len() * 2;
    unsafe {
        if OpenClipboard(0) == 0 {
            return Err("Could not open Windows clipboard".into());
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return Err("GlobalAlloc failed".into());
        }
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return Err("GlobalLock failed".into());
        }
        ptr::copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
        GlobalUnlock(hmem);
        if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return Err("SetClipboardData failed".into());
        }
        CloseClipboard();
        Ok(())
    }
}

pub fn read_text_from_clipboard() -> Result<String, String> {
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        if OpenClipboard(0) == 0 {
            return Err("Could not open Windows clipboard".into());
        }
        let hmem = GetClipboardData(CF_UNICODETEXT);
        if hmem.is_null() {
            CloseClipboard();
            return Err("Clipboard does not contain text".into());
        }
        let ptr_u16 = GlobalLock(hmem) as *const u16;
        if ptr_u16.is_null() {
            CloseClipboard();
            return Err("GlobalLock failed".into());
        }
        let mut len = 0usize;
        while *ptr_u16.add(len) != 0 && len < 2 * 1024 * 1024 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr_u16, len);
        let text = String::from_utf16_lossy(slice);
        GlobalUnlock(hmem);
        CloseClipboard();
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trip() {
        let cfg = LeetcordConfig {
            ui_theme: UiTheme::ProtonObsidian,
            ui_compact: true,
            ui_font: "Cascadia Mono".into(),
            ui_font_scale_pct: 110,
            auto_update: false,
            check_updates_on_start: true,
            backup_include_msglog: false,
            stereo_enabled: false,
            stereo_bitrate_kbps: 256,
            stereo_gain_db: 9,
            stereo_cbr: false,
            stereo_celt: true,
            stereo_music: false,
            stereo_fullband: true,
            stereo_disable_dtx: false,
            stereo_apm_guard: true,
            stereo_width: 140,
            stereo_balance: -15,
            stereo_haas_ms: 8,
            stereo_eq_bass_db: 4,
            stereo_eq_mid_db: -2,
            stereo_eq_treble_db: 5,
            stereo_gate_db: -42,
            stereo_swap_lr: true,
            stereo_hpf: true,
            stereo_compressor: true,
            stereo_hard_clip: false,
            stereo_mic_test: true,
            stereo_voice_messages: true,
            stereo_voice_message_bitrate_kbps: 256,
            msglog_enabled: true,
            msglog_delete_style: DeleteStyle::Overlay,
            msglog_log_deletes: true,
            msglog_collapse_deleted: true,
            msglog_log_edits: true,
            msglog_log_deleted_attachments: false,
            msglog_inline_edits: true,
            msglog_show_edit_diffs: true,
            msglog_separated_diffs: false,
            msglog_ignore_bots: false,
            msglog_ignore_self: true,
            msglog_ignore_self_edits: false,
            msglog_ignore_users: "111, 222".into(),
            msglog_ignore_channels: "333".into(),
            msglog_ignore_guilds: "444,555".into(),
            msglog_cached_self_id: "999888777".into(),
            silent_typing_enabled: true,
            silent_typing_default_hidden: false,
            silent_typing_hide_others: true,
            silent_typing_channels: "777,888".into(),
            no_telemetry_enabled: true,
            no_telemetry_block_science: true,
            no_telemetry_block_metrics: false,
            no_telemetry_block_sentry: true,
            platform_spoofer_enabled: true,
            platform_spoofer_target: SpoofPlatform::Android,
            fake_voice_enabled: true,
            fake_voice_mute: true,
            fake_voice_deafen: false,
            fake_voice_auto_mute: true,
            fake_voice_video: true,
            silent_call_enabled: true,
            silent_call_group: true,
            silent_call_dm: false,
            follow_user_enabled: true,
            follow_user_target_id: "1234567890".into(),
            follow_user_execute_on_follow: false,
            follow_user_only_manual: true,
            follow_user_follow_leave: true,
            follow_user_auto_move_back: true,
            proxy_enabled: true,
            proxy_url: "socks5://user:pass@127.0.0.1:1080".into(),
            proxy_bypass_local: false,
            custom_dns_enabled: true,
            custom_dns_provider: DnsProvider::Mullvad,
            custom_dns_v4_primary: "194.242.2.2".into(),
            custom_dns_v4_secondary: "194.242.2.3".into(),
            custom_dns_v6_primary: "2a07:e340::2".into(),
            custom_dns_v6_secondary: "2a07:e340::3".into(),
            custom_dns_fallback_system: false,
            custom_dns_cache_minutes: 30,
            ss_stereo_enabled: true,
            ss_stereo_bitrate_kbps: 510,
            ss_stereo_cbr: true,
            ss_stereo_celt: true,
            ss_stereo_music: true,
            ss_stereo_fullband: true,
            ss_stereo_disable_dtx: true,
            ss_stereo_disable_fec: true,
            ss_stereo_gain_db: 4,
            ss_stereo_width: 120,
            bs_enabled: true,
            bs_res_enabled: true,
            bs_width: 2560,
            bs_height: 1440,
            bs_fps_enabled: true,
            bs_fps: 240,
            bs_vbitrate_enabled: true,
            bs_vbitrate_kbps: 15_000,
            bs_abitrate_enabled: true,
            bs_abitrate_kbps: 256,
            bs_keyframe_enabled: true,
            bs_keyframe_ms: 3000,
            bs_codec: VideoCodec::H265,
            bs_hdr_enabled: true,
            bs_audio_src_enabled: true,
            bs_audio_src_pid: 4242,
            bs_audio_loopback: false,
            bs_dev_methods_mask: 0x55,
            bs_dev_verbose_log: false,
            external_plugins_enabled: true,
        };
        let parsed = LeetcordConfig::from_ini(&cfg.to_ini());
        assert_eq!(parsed, cfg);
        assert!(id_in_csv(&parsed.msglog_ignore_users, "222"));
        assert!(!id_in_csv(&parsed.msglog_ignore_users, "22"));
    }

    #[test]
    fn backup_bundle_round_trip() {
        let mut cfg = LeetcordConfig::default();
        cfg.ui_theme = UiTheme::CalAlabaster;
        cfg.stereo_gain_db = 6;
        let bundle = build_backup_bundle(&cfg, Some("MSG2|1|2|3|1|100|u|9|0|hi|||{}\n"));
        let (parsed, logs) = parse_backup_bundle(&bundle).unwrap();
        assert_eq!(parsed.ui_theme, UiTheme::CalAlabaster);
        assert_eq!(parsed.stereo_gain_db, 6);
        assert!(logs.unwrap().contains("MSG2|1|2|3"));
    }
}
