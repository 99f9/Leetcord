//! Leetcord Native Discord Settings Pages (GPUI + `design.md` Architectural Polish).
//!
//! Renders 5 dedicated native tabs directly inside Discord Phoenix's own left Settings sidebar
//! under the **Leetcord** category:
//!   Home | Plugins | Changelog | Backup & Restore | Updater
//!
//! Layout grammar matches Discord Phoenix's native Settings pages (`Voice & Video`,
//! `Appearance`, `Accessibility`, `Connected Apps`): open seamless canvas, crisp 20px section
//! headings, `1px` horizontal hairline dividers, clean left/right setting rows, and selective
//! hairline cards styled with `design.md` tokens (Cal.com + Tailscale + Proton).

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::config::{self, DnsProvider, LeetcordConfig, SpoofPlatform, UiTheme, VideoCodec};
use crate::gpui::{self, ButtonSize, ButtonVariant, ClickAction, Div, ManaButton};
use crate::offsets::SettingsOffsets;
use crate::plugins::{
    better_screenshare, custom_dns, ext_loader, fake_mute_deafen, follow_user, msglog,
    no_telemetry, platform_spoofer, proxy, silent_call, silent_typing, stereo, stereo_screenshare,
};
use crate::ui_kit::{
    divider, item_card, micro_chip, open_setting_row, open_toggle_row, page_heading,
    section_title, set_active_font_scale, stat_tile, status_pill, txt, txt_with_font,
    ThemePalette,
};
use crate::updater::{self, ChangelogResult, ReleaseEntry, UpdateImportance};

// ============================================================================
// Real Native Plugins Catalog (Zero Placeholder / Fake Plugins)
// ============================================================================

#[derive(Clone)]
struct RealPlugin {
    id: &'static str,
    title: &'static str,
    author: &'static str,
    category: &'static str,
    version: &'static str,
    description: &'static str,
}

const REAL_PLUGINS: [RealPlugin; 12] = [
    RealPlugin {
        id: "phoenix-stereo",
        title: "Phoenix Stereo",
        author: "99f9",
        category: "Audio",
        version: "v2.3.0",
        description: "Configurable stereo mic (Auto / 64-510 kbps) with DSP suite, stereo Mic Test, and stereo Voice Messages.",
    },
    RealPlugin {
        id: "stereo-screenshare",
        title: "Stereo Screenshare Audio",
        author: "99f9",
        category: "Audio",
        version: "v1.0.0",
        description: "Up to 510 kbps fullband CELT stereo screenshare audio with live gain, width, and presets.",
    },
    RealPlugin {
        id: "better-screenshare",
        title: "Better Screenshare [DEV]",
        author: "99f9",
        category: "Video",
        version: "dev",
        description: "Custom screenshare resolution, framerate up to 240 fps, bitrate, codec, HDR, keyframe interval, and audio source.",
    },
    RealPlugin {
        id: "message-logger",
        title: "Message Logger",
        author: "99f9",
        category: "Chat",
        version: "v2.0.0",
        description: "Keeps deleted and edited messages visible locally with edit diffs and history.",
    },
    RealPlugin {
        id: "silent-typing",
        title: "Silent Typing",
        author: "99f9",
        category: "Chat",
        version: "v1.0.0",
        description: "Hides your typing indicator from other users.",
    },
    RealPlugin {
        id: "no-telemetry",
        title: "No Telemetry",
        author: "99f9",
        category: "Privacy",
        version: "v1.0.0",
        description: "Blocks Discord analytics (/science), metrics (/metrics/v2), and Sentry reports.",
    },
    RealPlugin {
        id: "platform-spoofer",
        title: "Platform Spoofer",
        author: "99f9",
        category: "Privacy",
        version: "v1.0.0",
        description: "Spoofs your reported Discord platform live via Gateway re-identify (Desktop, Web, Mobile, Console, VR).",
    },
    RealPlugin {
        id: "fake-mute-deafen",
        title: "Fake Mute & Deafen",
        author: "99f9",
        category: "Audio",
        version: "v1.0.0",
        description: "Reports muted, deafened, or camera state to others while keeping your audio active.",
    },
    RealPlugin {
        id: "silent-call",
        title: "Silent Call",
        author: "99f9",
        category: "Audio",
        version: "v1.0.0",
        description: "Starts DM and Group DM calls without automatically ringing other participants.",
    },
    RealPlugin {
        id: "follow-user",
        title: "Follow User",
        author: "99f9",
        category: "Audio",
        version: "v1.0.0",
        description: "Automatically joins or leaves voice channels to follow a target user ID.",
    },
    RealPlugin {
        id: "proxy",
        title: "Proxy",
        author: "99f9",
        category: "Privacy",
        version: "v1.0.0",
        description: "Routes all Discord requests and Gateway traffic through an HTTP, HTTPS, SOCKS4, or SOCKS5 proxy.",
    },
    RealPlugin {
        id: "custom-dns",
        title: "Custom DNS",
        author: "99f9",
        category: "Privacy",
        version: "v1.0.0",
        description: "Resolves Discord DNS directly via DNS.SB, Quad9, Mullvad, Cloudflare, Google, or custom IPv4/IPv6 servers.",
    },
];

// ============================================================================
// Sidebar Tab Indices & State
// ============================================================================

#[allow(dead_code)]
const TAB_HOME: usize = 0;
const TAB_PLUGINS: usize = 1;
const TAB_CHANGELOG: usize = 2;
const TAB_BACKUP: usize = 3;
const TAB_UPDATER: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PluginFilter {
    All = 0,
    Enabled = 1,
    Audio = 2,
    Video = 5,
    Chat = 3,
    Privacy = 4,
}

impl PluginFilter {
    const ALL: [PluginFilter; 6] = [
        PluginFilter::All,
        PluginFilter::Enabled,
        PluginFilter::Audio,
        PluginFilter::Video,
        PluginFilter::Chat,
        PluginFilter::Privacy,
    ];

    fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Enabled,
            2 => Self::Audio,
            3 => Self::Chat,
            4 => Self::Privacy,
            5 => Self::Video,
            _ => Self::All,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Enabled => "Enabled",
            Self::Audio => "Audio",
            Self::Video => "Video",
            Self::Chat => "Chat",
            Self::Privacy => "Privacy",
        }
    }

    fn btn_id(self) -> &'static str {
        match self {
            Self::All => "lc-flt-all",
            Self::Enabled => "lc-flt-on",
            Self::Audio => "lc-flt-audio",
            Self::Video => "lc-flt-video",
            Self::Chat => "lc-flt-chat",
            Self::Privacy => "lc-flt-priv",
        }
    }
}

#[derive(Clone)]
enum ChangelogFetchState {
    Idle,
    Loading,
    Loaded(Vec<ReleaseEntry>),
    NoReleasesYet,
    Error(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchTarget {
    None,
    Plugins,
    History,
    FontInput,
}

const FONT_PRESETS: [(&str, &str, &str); 8] = [
    ("", "Discord Default", "lc-fnt-0"),
    ("gg sans", "gg sans", "lc-fnt-1"),
    ("ABC Ginto Nord", "ABC Ginto Nord", "lc-fnt-2"),
    ("gg sans mono", "gg sans mono", "lc-fnt-3"),
    ("Segoe UI", "Segoe UI", "lc-fnt-4"),
    ("Cascadia Mono", "Cascadia Mono", "lc-fnt-5"),
    ("Consolas", "Consolas", "lc-fnt-6"),
    ("Georgia", "Georgia", "lc-fnt-7"),
];

const FONT_SCALES: [(u16, &str, &str); 4] = [
    (90, "90%", "lc-fsc-0"),
    (100, "100%", "lc-fsc-1"),
    (110, "110%", "lc-fsc-2"),
    (120, "120%", "lc-fsc-3"),
];

struct HubState {
    search: String,
    search_target: SearchTarget,
    font_draft: String,
    filter: PluginFilter,
    show_offsets: bool,
    update_dismissed: bool,
    expanded_settings: Option<&'static str>,
    msglog_show_history: bool,
    msglog_history_filter: u32,
    msglog_history_hide_bots: bool,
    msglog_history_search: String,
    msglog_history_page: usize,
    msglog_visible_items: Vec<msglog::LoggedMsgSummary>,
    follow_recent_users: Vec<follow_user::SeenVoiceUser>,
    changelog_state: ChangelogFetchState,
    status_note: String,
    status_is_error: bool,
    offsets: Option<SettingsOffsets>,
}

impl HubState {
    fn new() -> Self {
        Self {
            search: String::new(),
            search_target: SearchTarget::None,
            font_draft: String::new(),
            filter: PluginFilter::All,
            show_offsets: false,
            update_dismissed: false,
            expanded_settings: None,
            msglog_show_history: false,
            msglog_history_filter: 0,
            msglog_history_hide_bots: false,
            msglog_history_search: String::new(),
            msglog_history_page: 0,
            msglog_visible_items: Vec::new(),
            follow_recent_users: Vec::new(),
            changelog_state: ChangelogFetchState::Idle,
            status_note: String::new(),
            status_is_error: false,
            offsets: None,
        }
    }
}

static STATE: OnceLock<Mutex<HubState>> = OnceLock::new();
static HUB_ACTIVE: AtomicBool = AtomicBool::new(false);
static SEARCH_FOCUSED_FAST: AtomicBool = AtomicBool::new(false);
static SUBCLASS_INSTALLED: AtomicBool = AtomicBool::new(false);
static DISCORD_HWND: AtomicIsize = AtomicIsize::new(0);

fn state_lock() -> &'static Mutex<HubState> {
    STATE.get_or_init(|| Mutex::new(HubState::new()))
}

pub fn init() {
    let _ = state_lock();
    gpui::register_click_handler(handle_click_action);
}

pub fn set_offsets(o: SettingsOffsets) {
    if let Ok(mut s) = state_lock().lock() {
        s.offsets = Some(o);
    }
}

pub fn set_active(active: bool) {
    HUB_ACTIVE.store(active, Ordering::Release);
    if !active {
        SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
        if let Ok(mut s) = state_lock().lock() {
            s.search_target = SearchTarget::None;
        }
    } else if !SUBCLASS_INSTALLED.load(Ordering::Acquire) {
        install_keyboard_subclass_on_main_thread();
    }
}

pub fn is_active() -> bool {
    HUB_ACTIVE.load(Ordering::Acquire)
}

fn trigger_changelog_fetch(force: bool) {
    {
        let Ok(mut s) = state_lock().lock() else {
            return;
        };
        if matches!(s.changelog_state, ChangelogFetchState::Loading) {
            return;
        }
        if !force && matches!(s.changelog_state, ChangelogFetchState::Loaded(_)) {
            return;
        }
        s.changelog_state = ChangelogFetchState::Loading;
    }

    std::thread::spawn(|| {
        let res = updater::fetch_changelog(8);
        if let Ok(mut s) = state_lock().lock() {
            s.changelog_state = match res {
                ChangelogResult::Loaded(v) => ChangelogFetchState::Loaded(v),
                ChangelogResult::NoReleasesYet => ChangelogFetchState::NoReleasesYet,
                ChangelogResult::Error(e) => ChangelogFetchState::Error(e),
            };
        }
    });
}

// ============================================================================
// Click Actions
// ============================================================================

const ACT_SWITCH_SIDEBAR_TAB: u32 = 1;
const ACT_TOGGLE_PLUGIN: u32 = 2;
const ACT_TOGGLE_PLUGIN_SETTINGS: u32 = 3;
const ACT_JUMP_PLUGIN_SETTINGS: u32 = 4;
const ACT_SET_FILTER: u32 = 5;
const ACT_TOGGLE_SEARCH_FOCUS: u32 = 6;
const ACT_CLEAR_SEARCH: u32 = 7;
const ACT_TOGGLE_OFFSETS: u32 = 8;
const ACT_RESCAN_OFFSETS: u32 = 9;
const ACT_OPEN_GITHUB: u32 = 10;

// Stereo & DSP
const ACT_STEREO_GAIN_DELTA: u32 = 20;
const ACT_STEREO_GAIN_RESET: u32 = 21;
const ACT_STEREO_TOGGLE_OPT: u32 = 22;
const ACT_STEREO_PROFILE: u32 = 23;
const ACT_STEREO_WIDTH: u32 = 24;
const ACT_STEREO_HAAS: u32 = 25;
const ACT_STEREO_GATE: u32 = 26;
const ACT_STEREO_DSP_TOGGLE: u32 = 27;
const ACT_STEREO_SET_BITRATE: u32 = 247;
const ACT_STEREO_BITRATE_DELTA: u32 = 248;

// External Native DLL Plugins
const ACT_EXT_TOGGLE_LOADER: u32 = 140;
const ACT_EXT_RELOAD_ALL: u32 = 141;
const ACT_EXT_OPEN_FOLDER: u32 = 142;
const ACT_EXT_UNLOAD_IDX: u32 = 143;

// Message Logger
const ACT_MSGLOG_TOGGLE_OPT: u32 = 30;
const ACT_MSGLOG_RESTORE: u32 = 31;
const ACT_MSGLOG_CLEAR_ALL: u32 = 32;
const ACT_MSGLOG_TOGGLE_HISTORY: u32 = 33;
const ACT_MSGLOG_HISTORY_FILTER: u32 = 34;
const ACT_MSGLOG_REMOVE_ENTRY: u32 = 35;
const ACT_MSGLOG_COPY_ENTRY: u32 = 36;
const ACT_MSGLOG_HISTORY_PAGE: u32 = 37;
const ACT_MSGLOG_HISTORY_HIDE_BOTS: u32 = 38;
const ACT_MSGLOG_HISTORY_SEARCH_FOCUS: u32 = 39;
const ACT_MSGLOG_HISTORY_SEARCH_CLEAR: u32 = 80;
const ACT_MSGLOG_EXPORT_TXT: u32 = 81;

// Silent Typing
const ACT_SILENT_TYPING_TOGGLE_OPT: u32 = 85;
const ACT_SILENT_TYPING_TOGGLE_LAST_CH: u32 = 86;
const ACT_SILENT_TYPING_CLEAR_LIST: u32 = 87;

// No Telemetry
const ACT_NO_TELEMETRY_TOGGLE_OPT: u32 = 88;

// Platform Spoofer
const ACT_PLATFORM_SET: u32 = 90;
const ACT_PLATFORM_RESTART: u32 = 101;
const ACT_PLATFORM_REIDENTIFY: u32 = 102;

// Fake Mute & Deafen
const ACT_FAKE_VOICE_TOGGLE_OPT: u32 = 91;

// Silent Call
const ACT_SILENT_CALL_TOGGLE_OPT: u32 = 92;

// Follow User
const ACT_FOLLOW_TOGGLE_OPT: u32 = 93;
const ACT_FOLLOW_PASTE_ID: u32 = 94;
const ACT_FOLLOW_NOW: u32 = 95;
const ACT_FOLLOW_UNFOLLOW: u32 = 96;
const ACT_FOLLOW_PICK_RECENT: u32 = 97;

// Proxy
const ACT_PROXY_PASTE_URL: u32 = 110;
const ACT_PROXY_CLEAR_URL: u32 = 111;
const ACT_PROXY_SET_SCHEME: u32 = 112;
const ACT_PROXY_TOGGLE_BYPASS: u32 = 113;
const ACT_PROXY_TEST: u32 = 114;
const ACT_PROXY_APPLY_RECONNECT: u32 = 115;

// Fonts & Typography
const ACT_FONT_SET_PRESET: u32 = 120;
const ACT_FONT_FOCUS_CUSTOM: u32 = 121;
const ACT_FONT_APPLY_CUSTOM: u32 = 122;
const ACT_FONT_PASTE_CUSTOM: u32 = 123;
const ACT_FONT_RESET: u32 = 124;
const ACT_FONT_SET_SCALE: u32 = 125;

// Stereo Voice Messages bitrate
const ACT_STEREO_VM_BITRATE: u32 = 135;

// Custom DNS
const ACT_DNS_SET_PROVIDER: u32 = 200;
const ACT_DNS_PASTE_V4: u32 = 201;
const ACT_DNS_PASTE_V6: u32 = 202;
const ACT_DNS_CLEAR_CUSTOM: u32 = 203;
const ACT_DNS_TOGGLE_FALLBACK: u32 = 204;
const ACT_DNS_SET_TTL: u32 = 205;
const ACT_DNS_TEST: u32 = 206;
const ACT_DNS_CLEAR_CACHE: u32 = 207;
const ACT_DNS_RECONNECT: u32 = 208;

// Stereo Screenshare Audio
const ACT_SS_SET_PRESET: u32 = 220;
const ACT_SS_TOGGLE_FLAG: u32 = 221;
const ACT_SS_SET_BITRATE: u32 = 222;
const ACT_SS_GAIN_DELTA: u32 = 223;
const ACT_SS_WIDTH_DELTA: u32 = 224;
const ACT_SS_TEST_TONE: u32 = 225;

// Better Screenshare [DEV LAB]
const ACT_BS_SET_PRESET: u32 = 230;
const ACT_BS_TOGGLE_OPT: u32 = 231;
const ACT_BS_SET_RES: u32 = 232;
const ACT_BS_WIDTH_DELTA: u32 = 233;
const ACT_BS_HEIGHT_DELTA: u32 = 234;
const ACT_BS_SET_FPS: u32 = 235;
const ACT_BS_FPS_DELTA: u32 = 236;
const ACT_BS_SET_VBITRATE: u32 = 237;
const ACT_BS_VBITRATE_DELTA: u32 = 238;
const ACT_BS_SET_ABITRATE: u32 = 239;
const ACT_BS_SET_KEYFRAME: u32 = 240;
const ACT_BS_SET_CODEC: u32 = 241;
const ACT_BS_REFRESH_AUDIO_SRC: u32 = 242;
const ACT_BS_SET_AUDIO_PID: u32 = 243;
const ACT_BS_TOGGLE_METHOD: u32 = 244;
const ACT_BS_DUMP_LOG: u32 = 245;
const ACT_BS_CLEAR_TRACE: u32 = 246;

// Changelog
const ACT_REFRESH_CHANGELOG: u32 = 50;
const ACT_OPEN_RELEASE_INDEX: u32 = 51;

// Backup & Restore
const ACT_BACKUP_TOGGLE_LOGS: u32 = 60;
const ACT_BACKUP_CREATE: u32 = 61;
const ACT_BACKUP_EXPORT_DESKTOP: u32 = 62;
const ACT_BACKUP_COPY_CLIPBOARD: u32 = 63;
const ACT_BACKUP_IMPORT_CLIPBOARD: u32 = 64;
const ACT_BACKUP_OPEN_FOLDER: u32 = 65;
const ACT_BACKUP_RESTORE_INDEX: u32 = 66;
const ACT_BACKUP_DELETE_INDEX: u32 = 67;
const ACT_BACKUP_RESET_DEFAULTS: u32 = 68;

// Updater
const ACT_UPDATE_CHECK_NOW: u32 = 70;
const ACT_UPDATE_TOGGLE_AUTO: u32 = 71;
const ACT_UPDATE_TOGGLE_STARTUP: u32 = 72;
const ACT_UPDATE_STAGE_NOW: u32 = 73;
const ACT_UPDATE_APPLY_RESTART: u32 = 74;
const ACT_OPEN_UPDATE_RELEASE: u32 = 75;
const ACT_DISMISS_UPDATE: u32 = 76;

fn set_note(msg: impl Into<String>, is_err: bool) {
    if let Ok(mut s) = state_lock().lock() {
        s.status_note = msg.into();
        s.status_is_error = is_err;
    }
}

fn handle_click_action(action: ClickAction, app: *mut u8) {
    unsafe {
        crate::native_menu::capture_client_from_app(app);
    }
    let mut should_notify = true;
    match action.kind {
        ACT_SWITCH_SIDEBAR_TAB => {
            let tab = action.arg as usize;
            if let Ok(mut s) = state_lock().lock() {
                s.search_target = SearchTarget::None;
                SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
            }
            if tab == TAB_CHANGELOG {
                trigger_changelog_fetch(false);
            }
            crate::switch_sidebar_tab(tab, app);
            should_notify = false;
        }
        ACT_TOGGLE_PLUGIN => {
            if let Some(p) = REAL_PLUGINS.get(action.arg as usize) {
                let now_on = match p.id {
                    "phoenix-stereo" => {
                        let next = config::update(|c| c.stereo_enabled = !c.stereo_enabled);
                        stereo::notify_config_changed(&next);
                        next.stereo_enabled
                    }
                    "message-logger" => {
                        let next = config::update(|c| c.msglog_enabled = !c.msglog_enabled);
                        next.msglog_enabled
                    }
                    "silent-typing" => {
                        let next = config::update(|c| {
                            c.silent_typing_enabled = !c.silent_typing_enabled
                        });
                        next.silent_typing_enabled
                    }
                    "no-telemetry" => {
                        let next = config::update(|c| {
                            c.no_telemetry_enabled = !c.no_telemetry_enabled
                        });
                        next.no_telemetry_enabled
                    }
                    "platform-spoofer" => {
                        let next = config::update(|c| {
                            c.platform_spoofer_enabled = !c.platform_spoofer_enabled
                        });
                        let _ = platform_spoofer::trigger_live_reidentify();
                        next.platform_spoofer_enabled
                    }
                    "fake-mute-deafen" => {
                        let next = config::update(|c| {
                            c.fake_voice_enabled = !c.fake_voice_enabled
                        });
                        fake_mute_deafen::reapply_local_audio();
                        fake_mute_deafen::broadcast_voice_state();
                        next.fake_voice_enabled
                    }
                    "silent-call" => {
                        let next = config::update(|c| {
                            c.silent_call_enabled = !c.silent_call_enabled
                        });
                        next.silent_call_enabled
                    }
                    "follow-user" => {
                        let next = config::update(|c| {
                            c.follow_user_enabled = !c.follow_user_enabled
                        });
                        next.follow_user_enabled
                    }
                    "proxy" => {
                        let next = config::update(|c| {
                            c.proxy_enabled = !c.proxy_enabled
                        });
                        proxy::apply_live(true);
                        next.proxy_enabled
                    }
                    "custom-dns" => {
                        let next = config::update(|c| {
                            c.custom_dns_enabled = !c.custom_dns_enabled
                        });
                        custom_dns::on_config_changed();
                        next.custom_dns_enabled
                    }
                    "stereo-screenshare" => {
                        let next = config::update(|c| {
                            c.ss_stereo_enabled = !c.ss_stereo_enabled
                        });
                        stereo_screenshare::sync_config(&next);
                        better_screenshare::sync_config(&next);
                        next.ss_stereo_enabled
                    }
                    "better-screenshare" => {
                        let next = config::update(|c| {
                            c.bs_enabled = !c.bs_enabled
                        });
                        better_screenshare::sync_config(&next);
                        next.bs_enabled
                    }
                    _ => false,
                };
                if !now_on {
                    if let Ok(mut s) = state_lock().lock() {
                        if s.expanded_settings == Some(p.id) {
                            s.expanded_settings = None;
                        }
                    }
                }
                set_note(
                    if now_on {
                        format!("Enabled {} ({})", p.title, p.version)
                    } else {
                        format!("Disabled {}", p.title)
                    },
                    false,
                );
            }
        }
        ACT_TOGGLE_PLUGIN_SETTINGS => {
            if let Ok(mut s) = state_lock().lock() {
                s.search_target = SearchTarget::None;
                SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
                let target_id = REAL_PLUGINS.get(action.arg as usize).map(|p| p.id);
                if s.expanded_settings == target_id {
                    s.expanded_settings = None;
                } else {
                    s.expanded_settings = target_id;
                }
            }
        }
        ACT_JUMP_PLUGIN_SETTINGS => {
            if let Ok(mut s) = state_lock().lock() {
                s.filter = PluginFilter::All;
                s.search.clear();
                s.search_target = SearchTarget::None;
                SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
                s.expanded_settings = REAL_PLUGINS.get(action.arg as usize).map(|p| p.id);
            }
            crate::switch_sidebar_tab(TAB_PLUGINS, app);
            should_notify = false;
        }
        ACT_SET_FILTER => {
            if let Ok(mut s) = state_lock().lock() {
                s.filter = PluginFilter::from_u32(action.arg);
                s.search_target = SearchTarget::None;
                SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
            }
        }
        ACT_TOGGLE_SEARCH_FOCUS => {
            if let Ok(mut s) = state_lock().lock() {
                if s.search_target == SearchTarget::Plugins {
                    s.search_target = SearchTarget::None;
                    SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
                    s.status_note.clear();
                } else {
                    s.search_target = SearchTarget::Plugins;
                    SEARCH_FOCUSED_FAST.store(true, Ordering::Release);
                    s.status_note = "Typing into plugin search — press Esc or Done to stop.".into();
                    s.status_is_error = false;
                }
            }
        }
        ACT_CLEAR_SEARCH => {
            if let Ok(mut s) = state_lock().lock() {
                s.search.clear();
                s.status_note.clear();
            }
        }
        ACT_TOGGLE_OFFSETS => {
            if let Ok(mut s) = state_lock().lock() {
                s.show_offsets = !s.show_offsets;
            }
        }
        ACT_RESCAN_OFFSETS => {
            set_note("Running live Auto-Offset Finder on Discord.exe...", false);
            crate::trigger_live_offset_rescan();
            if let Ok(mut s) = state_lock().lock() {
                if let Some(ref o) = s.offsets {
                    s.status_note = format!(
                        "Verified {}/{} offsets in {} ms (v{})",
                        o.resolved_count(),
                        SettingsOffsets::TOTAL_COUNT,
                        o.scan_ms,
                        o.version
                    );
                    s.status_is_error = false;
                }
            }
        }
        ACT_OPEN_GITHUB => {
            open_url_in_browser(updater::GITHUB_REPO_URL);
            should_notify = false;
        }
        ACT_STEREO_GAIN_DELTA => {
            let delta = action.arg as i32 as i16;
            let next = config::update(|c| {
                c.stereo_gain_db =
                    (c.stereo_gain_db + delta).clamp(config::MIN_GAIN_DB, config::MAX_GAIN_DB);
            });
            stereo::notify_config_changed(&next);
            set_note(
                format!("Phoenix Stereo gain set to {:+} dB (live)", next.stereo_gain_db),
                false,
            );
        }
        ACT_STEREO_GAIN_RESET => {
            let next = config::update(|c| c.stereo_gain_db = 0);
            stereo::notify_config_changed(&next);
            set_note("Phoenix Stereo gain reset to 0 dB", false);
        }
        ACT_STEREO_TOGGLE_OPT => {
            let next = config::update(|c| match action.arg {
                0 => c.stereo_cbr = !c.stereo_cbr,
                1 => c.stereo_celt = !c.stereo_celt,
                2 => c.stereo_music = !c.stereo_music,
                3 => c.stereo_fullband = !c.stereo_fullband,
                4 => c.stereo_disable_dtx = !c.stereo_disable_dtx,
                5 => c.stereo_apm_guard = !c.stereo_apm_guard,
                6 => c.stereo_mic_test = !c.stereo_mic_test,
                7 => c.stereo_voice_messages = !c.stereo_voice_messages,
                _ => {}
            });
            stereo::notify_config_changed(&next);
            let msg = match action.arg {
                6 => format!(
                    "Stereo Mic Test {} (re-toggle Mic Test if currently active)",
                    if next.stereo_mic_test { "enabled" } else { "disabled" }
                ),
                7 => format!(
                    "Stereo Voice Messages {} ({} kbps 2ch Ogg/Opus)",
                    if next.stereo_voice_messages { "enabled" } else { "disabled" },
                    next.stereo_voice_message_bitrate_kbps
                ),
                _ => "Updated Phoenix Stereo codec option (applied live)".to_string(),
            };
            set_note(msg, false);
        }
        ACT_STEREO_VM_BITRATE => {
            const RATES: [u32; 5] = [64, 128, 256, 384, 510];
            if let Some(&kbps) = RATES.get(action.arg as usize) {
                let next = config::update(|c| c.stereo_voice_message_bitrate_kbps = kbps);
                stereo::notify_config_changed(&next);
                set_note(
                    format!("Stereo Voice Message bitrate set to {kbps} kbps (applies on next recording)"),
                    false,
                );
            }
        }
        ACT_STEREO_SET_BITRATE => {
            let target = if action.arg == 0 {
                0
            } else {
                action.arg.clamp(64, 510)
            };
            let next = config::update(|c| c.stereo_bitrate_kbps = target);
            stereo::notify_config_changed(&next);
            let msg = if next.stereo_bitrate_kbps == 0 {
                "Phoenix Stereo voice bitrate set to Auto (follows Discord channel slider, live)".to_string()
            } else {
                format!(
                    "Phoenix Stereo voice bitrate set to {} kbps (~{} kbps wire, applied live)",
                    next.stereo_bitrate_kbps,
                    next.stereo_bitrate_kbps + 25
                )
            };
            set_note(msg, false);
        }
        ACT_STEREO_BITRATE_DELTA => {
            let delta = action.arg as i32;
            let fallback = stereo::status_snapshot().discord_bitrate_kbps.clamp(64, 510) as i32;
            let next = config::update(|c| {
                let base = if c.stereo_bitrate_kbps == 0 {
                    fallback
                } else {
                    c.stereo_bitrate_kbps as i32
                };
                c.stereo_bitrate_kbps = (base + delta).clamp(64, 510) as u32;
            });
            stereo::notify_config_changed(&next);
            set_note(
                format!(
                    "Phoenix Stereo voice bitrate set to {} kbps (live)",
                    next.stereo_bitrate_kbps
                ),
                false,
            );
        }
        ACT_STEREO_PROFILE => {
            let label = match action.arg {
                0 => "Clean",
                1 => "Vocal",
                2 => "Music",
                _ => "Boost",
            };
            let next = config::update(|c| match action.arg {
                0 => {
                    c.stereo_gain_db = 0;
                    c.stereo_width = 100;
                    c.stereo_balance = 0;
                    c.stereo_haas_ms = 0;
                    c.stereo_eq_bass_db = 0;
                    c.stereo_eq_mid_db = 0;
                    c.stereo_eq_treble_db = 0;
                    c.stereo_gate_db = config::GATE_OFF_DB;
                    c.stereo_hpf = false;
                    c.stereo_compressor = false;
                    c.stereo_hard_clip = false;
                }
                1 => {
                    c.stereo_gain_db = 4;
                    c.stereo_width = 115;
                    c.stereo_haas_ms = 0;
                    c.stereo_eq_bass_db = -2;
                    c.stereo_eq_mid_db = 3;
                    c.stereo_eq_treble_db = 2;
                    c.stereo_gate_db = -42;
                    c.stereo_hpf = true;
                    c.stereo_compressor = true;
                    c.stereo_hard_clip = false;
                }
                2 => {
                    c.stereo_gain_db = 0;
                    c.stereo_width = 145;
                    c.stereo_haas_ms = 6;
                    c.stereo_eq_bass_db = 3;
                    c.stereo_eq_mid_db = 0;
                    c.stereo_eq_treble_db = 2;
                    c.stereo_gate_db = config::GATE_OFF_DB;
                    c.stereo_hpf = false;
                    c.stereo_compressor = false;
                    c.stereo_hard_clip = false;
                }
                _ => {
                    c.stereo_gain_db = 12;
                    c.stereo_width = 130;
                    c.stereo_haas_ms = 8;
                    c.stereo_eq_bass_db = 4;
                    c.stereo_eq_mid_db = 2;
                    c.stereo_eq_treble_db = 3;
                    c.stereo_gate_db = -38;
                    c.stereo_hpf = true;
                    c.stereo_compressor = true;
                    c.stereo_hard_clip = false;
                }
            });
            stereo::notify_config_changed(&next);
            set_note(format!("Applied Phoenix Stereo profile: {label}"), false);
        }
        ACT_STEREO_WIDTH => {
            const WIDTHS: [u16; 4] = [0, 100, 150, 200];
            if let Some(&w) = WIDTHS.get(action.arg as usize) {
                let next = config::update(|c| c.stereo_width = w);
                stereo::notify_config_changed(&next);
                set_note(format!("Stereo width set to {w}%"), false);
            }
        }
        ACT_STEREO_HAAS => {
            const HAAS: [u8; 4] = [0, 5, 10, 15];
            if let Some(&ms) = HAAS.get(action.arg as usize) {
                let next = config::update(|c| c.stereo_haas_ms = ms);
                stereo::notify_config_changed(&next);
                set_note(format!("Haas stereo widener set to {ms} ms"), false);
            }
        }
        ACT_STEREO_GATE => {
            const GATES: [i16; 4] = [config::GATE_OFF_DB, -45, -35, -25];
            if let Some(&db) = GATES.get(action.arg as usize) {
                let next = config::update(|c| c.stereo_gate_db = db);
                stereo::notify_config_changed(&next);
                set_note(
                    if db <= config::GATE_OFF_DB {
                        "Noise gate disabled".to_string()
                    } else {
                        format!("Noise gate threshold set to {db} dB")
                    },
                    false,
                );
            }
        }
        ACT_STEREO_DSP_TOGGLE => {
            let next = config::update(|c| match action.arg {
                0 => c.stereo_hpf = !c.stereo_hpf,
                1 => c.stereo_compressor = !c.stereo_compressor,
                2 => c.stereo_swap_lr = !c.stereo_swap_lr,
                3 => c.stereo_hard_clip = !c.stereo_hard_clip,
                _ => {}
            });
            stereo::notify_config_changed(&next);
            set_note("Updated Phoenix Stereo DSP chain (applied live)", false);
        }
        ACT_EXT_TOGGLE_LOADER => {
            let next = config::update(|c| c.external_plugins_enabled = !c.external_plugins_enabled);
            if next.external_plugins_enabled {
                let (ok, fail) = ext_loader::reload_all();
                set_note(format!("External DLL loader enabled (loaded {ok}, failed {fail})."), fail > 0);
            } else {
                ext_loader::unload_all();
                set_note("External DLL loader disabled and unloaded all external plugins.", false);
            }
        }
        ACT_EXT_RELOAD_ALL => {
            let (ok, fail) = ext_loader::reload_all();
            set_note(
                format!("Reloaded external plugins folder: {ok} loaded, {fail} failed."),
                fail > 0,
            );
        }
        ACT_EXT_OPEN_FOLDER => {
            let dir = ext_loader::plugins_dir();
            let _ = std::fs::create_dir_all(&dir);
            open_url_in_browser(&dir.to_string_lossy());
            should_notify = false;
        }
        ACT_EXT_UNLOAD_IDX => {
            if let Some(name) = ext_loader::unload_by_index(action.arg as usize) {
                set_note(format!("Unloaded external plugin '{name}'."), false);
            }
        }
        ACT_MSGLOG_TOGGLE_OPT => {
            let next = config::update(|c| match action.arg {
                0 => c.msglog_delete_style = c.msglog_delete_style.toggled(),
                1 => c.msglog_log_deletes = !c.msglog_log_deletes,
                2 => c.msglog_collapse_deleted = !c.msglog_collapse_deleted,
                3 => c.msglog_log_deleted_attachments = !c.msglog_log_deleted_attachments,
                4 => c.msglog_log_edits = !c.msglog_log_edits,
                5 => c.msglog_inline_edits = !c.msglog_inline_edits,
                6 => {
                    c.msglog_show_edit_diffs = !c.msglog_show_edit_diffs;
                    if !c.msglog_show_edit_diffs {
                        c.msglog_separated_diffs = false;
                    }
                }
                7 => {
                    if c.msglog_show_edit_diffs {
                        c.msglog_separated_diffs = !c.msglog_separated_diffs;
                    }
                }
                8 => c.msglog_ignore_bots = !c.msglog_ignore_bots,
                9 => c.msglog_ignore_self = !c.msglog_ignore_self,
                10 => {
                    if !c.msglog_ignore_self {
                        c.msglog_ignore_self_edits = !c.msglog_ignore_self_edits;
                    }
                }
                _ => {}
            });
            set_note(
                format!(
                    "Message Logger updated (style={}, diffs={}, ignoreBots={}, ignoreSelf={})",
                    next.msglog_delete_style.label(),
                    if next.msglog_show_edit_diffs {
                        if next.msglog_separated_diffs { "Separated" } else { "Inline" }
                    } else {
                        "OFF"
                    },
                    if next.msglog_ignore_bots { "ON" } else { "OFF" },
                    if next.msglog_ignore_self { "ON" } else { "OFF" },
                ),
                false,
            );
        }
        ACT_MSGLOG_RESTORE => {
            msglog::request_restore_replay();
            set_note("Queued saved deleted/edited messages for restore on next Gateway event.", false);
        }
        ACT_MSGLOG_CLEAR_ALL => {
            msglog::clear_all_logs();
            if let Ok(mut s) = state_lock().lock() {
                s.msglog_history_page = 0;
                s.msglog_visible_items.clear();
            }
            set_note("Cleared all saved Message Logger history from memory and disk.", false);
        }
        ACT_MSGLOG_TOGGLE_HISTORY => {
            if let Ok(mut s) = state_lock().lock() {
                s.msglog_show_history = !s.msglog_show_history;
                if !s.msglog_show_history && s.search_target == SearchTarget::History {
                    s.search_target = SearchTarget::None;
                    SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
                }
            }
        }
        ACT_MSGLOG_HISTORY_FILTER => {
            if let Ok(mut s) = state_lock().lock() {
                s.msglog_history_filter = action.arg.min(3);
                s.msglog_history_page = 0;
            }
        }
        ACT_MSGLOG_HISTORY_HIDE_BOTS => {
            if let Ok(mut s) = state_lock().lock() {
                s.msglog_history_hide_bots = !s.msglog_history_hide_bots;
                s.msglog_history_page = 0;
            }
        }
        ACT_MSGLOG_HISTORY_PAGE => {
            if let Ok(mut s) = state_lock().lock() {
                if action.arg == 0 {
                    s.msglog_history_page = s.msglog_history_page.saturating_sub(1);
                } else {
                    s.msglog_history_page = s.msglog_history_page.saturating_add(1);
                }
            }
        }
        ACT_MSGLOG_HISTORY_SEARCH_FOCUS => {
            if let Ok(mut s) = state_lock().lock() {
                if s.search_target == SearchTarget::History {
                    s.search_target = SearchTarget::None;
                    SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
                    s.status_note.clear();
                } else {
                    s.search_target = SearchTarget::History;
                    SEARCH_FOCUSED_FAST.store(true, Ordering::Release);
                    s.status_note =
                        "Typing into Message Logger search (author, text, channel) — Esc or Done to stop."
                            .into();
                    s.status_is_error = false;
                }
            }
        }
        ACT_MSGLOG_HISTORY_SEARCH_CLEAR => {
            if let Ok(mut s) = state_lock().lock() {
                s.msglog_history_search.clear();
                s.msglog_history_page = 0;
            }
        }
        ACT_MSGLOG_COPY_ENTRY => {
            let item_opt = state_lock()
                .lock()
                .ok()
                .and_then(|s| s.msglog_visible_items.get(action.arg as usize).cloned());
            if let Some(target) = item_opt {
                let text = msglog::format_entry_for_clipboard(&target);
                match config::copy_text_to_clipboard(&text) {
                    Ok(()) => set_note(
                        format!(
                            "Copied logged message from {} to clipboard.",
                            if target.author.is_empty() { "unknown" } else { &target.author }
                        ),
                        false,
                    ),
                    Err(e) => set_note(e, true),
                }
            }
        }
        ACT_MSGLOG_REMOVE_ENTRY => {
            let item_opt = state_lock()
                .lock()
                .ok()
                .and_then(|s| s.msglog_visible_items.get(action.arg as usize).cloned());
            if let Some(target) = item_opt {
                if msglog::remove_logged_message(&target.channel_id, &target.msg_id) {
                    set_note(format!("Removed logged message {} from history.", target.msg_id), false);
                }
            }
        }
        ACT_MSGLOG_EXPORT_TXT => match msglog::export_logs_to_desktop(
            state_lock()
                .lock()
                .map(|s| s.msglog_history_hide_bots)
                .unwrap_or(false),
        ) {
            Ok((path, n)) => set_note(
                format!("Exported {n} logged messages to {}", path.display()),
                false,
            ),
            Err(e) => set_note(e, true),
        },
        ACT_SILENT_TYPING_TOGGLE_OPT => {
            let _ = config::update(|c| match action.arg {
                0 => c.silent_typing_default_hidden = !c.silent_typing_default_hidden,
                1 => c.silent_typing_hide_others = !c.silent_typing_hide_others,
                _ => {}
            });
            set_note("Updated Silent Typing setting.", false);
        }
        ACT_SILENT_TYPING_TOGGLE_LAST_CH => {
            let last_ch = silent_typing::stats_snapshot().last_channel_id;
            match silent_typing::toggle_channel_in_list(last_ch) {
                Some(true) => set_note(format!("Added channel {last_ch} to Silent Typing list."), false),
                Some(false) => set_note(format!("Removed channel {last_ch} from Silent Typing list."), false),
                None => set_note("Type in a channel first so Leetcord can capture its ID.", true),
            }
        }
        ACT_SILENT_TYPING_CLEAR_LIST => {
            let _ = config::update(|c| c.silent_typing_channels.clear());
            set_note("Cleared Silent Typing channel list.", false);
        }
        ACT_NO_TELEMETRY_TOGGLE_OPT => {
            let _ = config::update(|c| match action.arg {
                0 => c.no_telemetry_block_science = !c.no_telemetry_block_science,
                1 => c.no_telemetry_block_metrics = !c.no_telemetry_block_metrics,
                2 => c.no_telemetry_block_sentry = !c.no_telemetry_block_sentry,
                _ => {}
            });
            set_note("Updated No Telemetry setting.", false);
        }
        ACT_PLATFORM_SET => {
            if let Some(&plat) = SpoofPlatform::ALL.get(action.arg as usize) {
                let _ = config::update(|c| {
                    c.platform_spoofer_enabled = true;
                    c.platform_spoofer_target = plat;
                });
                let live = platform_spoofer::trigger_live_reidentify();
                set_note(
                    if live {
                        format!("Switched platform live to {}.", plat.label())
                    } else {
                        format!(
                            "Platform set to {} — click Restart Discord to apply.",
                            plat.label()
                        )
                    },
                    false,
                );
            }
        }
        ACT_PLATFORM_REIDENTIFY => {
            let plat = config::get().platform_spoofer_target;
            let live = platform_spoofer::trigger_live_reidentify();
            set_note(
                if live {
                    format!("Re-identifying live as {}...", plat.label())
                } else {
                    "Live Gateway reconnect unavailable on this build — use Restart Discord."
                        .to_string()
                },
                !live,
            );
        }
        ACT_PLATFORM_RESTART => match platform_spoofer::restart_discord() {
            Ok(()) => set_note("Restarting Discord Phoenix with Leetcord...", false),
            Err(e) => set_note(e, true),
        },
        ACT_FAKE_VOICE_TOGGLE_OPT => {
            let _ = config::update(|c| match action.arg {
                0 => c.fake_voice_mute = !c.fake_voice_mute,
                1 => c.fake_voice_deafen = !c.fake_voice_deafen,
                2 => c.fake_voice_auto_mute = !c.fake_voice_auto_mute,
                3 => c.fake_voice_video = !c.fake_voice_video,
                _ => {}
            });
            let applied = if action.arg == 3 {
                fake_mute_deafen::broadcast_voice_state()
            } else {
                fake_mute_deafen::reapply_local_audio()
            };
            set_note(
                if applied {
                    "Updated Fake Mute & Deafen (synced live)."
                } else {
                    "Updated Fake Mute & Deafen."
                },
                false,
            );
        }
        ACT_SILENT_CALL_TOGGLE_OPT => {
            let _ = config::update(|c| match action.arg {
                0 => c.silent_call_group = !c.silent_call_group,
                1 => c.silent_call_dm = !c.silent_call_dm,
                _ => {}
            });
            set_note("Updated Silent Call setting.", false);
        }
        ACT_FOLLOW_TOGGLE_OPT => {
            let _ = config::update(|c| match action.arg {
                0 => c.follow_user_execute_on_follow = !c.follow_user_execute_on_follow,
                1 => c.follow_user_only_manual = !c.follow_user_only_manual,
                2 => c.follow_user_follow_leave = !c.follow_user_follow_leave,
                3 => c.follow_user_auto_move_back = !c.follow_user_auto_move_back,
                _ => {}
            });
            set_note("Updated Follow User setting.", false);
        }
        ACT_FOLLOW_PASTE_ID => match config::read_text_from_clipboard() {
            Ok(raw) => {
                let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
                if digits.len() >= 15 && digits.len() <= 22 {
                    follow_user::set_target_user(&digits);
                    set_note(format!("Following user ID {digits}"), false);
                } else {
                    set_note("Clipboard does not contain a valid Discord user ID.", true);
                }
            }
            Err(e) => set_note(e, true),
        },
        ACT_FOLLOW_NOW => {
            if follow_user::trigger_follow_now() {
                set_note("Jumping to target user's voice channel...", false);
            } else {
                set_note("Target user is not in a known voice channel yet.", true);
            }
        }
        ACT_FOLLOW_UNFOLLOW => {
            follow_user::unfollow();
            set_note("Unfollowed target user.", false);
        }
        ACT_FOLLOW_PICK_RECENT => {
            let picked = state_lock()
                .lock()
                .ok()
                .and_then(|s| s.follow_recent_users.get(action.arg as usize).cloned());
            if let Some(u) = picked {
                follow_user::set_target_user(&u.user_id.to_string());
                set_note(format!("Following {} ({})", u.display_name, u.user_id), false);
            }
        }
        ACT_PROXY_PASTE_URL => match config::read_text_from_clipboard() {
            Ok(raw) => match proxy::parse_proxy_url(&raw) {
                Ok(parsed) => {
                    let masked = proxy::mask_proxy_for_display(&parsed.normalized);
                    let next = config::update(|c| {
                        c.proxy_url = parsed.normalized;
                    });
                    if next.proxy_enabled {
                        proxy::apply_live(true);
                        set_note(format!("Proxy updated to {masked} (reconnecting Gateway)."), false);
                    } else {
                        set_note(format!("Proxy set to {masked}. Enable Proxy to route traffic."), false);
                    }
                }
                Err(e) => set_note(format!("Invalid proxy URL: {e}"), true),
            },
            Err(e) => set_note(e, true),
        },
        ACT_PROXY_CLEAR_URL => {
            let next = config::update(|c| {
                c.proxy_url.clear();
                c.proxy_enabled = false;
            });
            let _ = next;
            proxy::apply_live(true);
            set_note("Cleared proxy URL and switched back to direct.", false);
        }
        ACT_PROXY_SET_SCHEME => {
            if let Some(&scheme) = proxy::ProxyScheme::ALL.get(action.arg as usize) {
                let cur = config::get().proxy_url;
                if let Some(updated) = proxy::with_scheme(&cur, scheme) {
                    let masked = proxy::mask_proxy_for_display(&updated);
                    let next = config::update(|c| c.proxy_url = updated);
                    if next.proxy_enabled {
                        proxy::apply_live(true);
                    }
                    set_note(format!("Proxy protocol set to {} ({masked}).", scheme.label()), false);
                } else {
                    set_note("Paste a proxy address first.", true);
                }
            }
        }
        ACT_PROXY_TOGGLE_BYPASS => {
            let next = config::update(|c| c.proxy_bypass_local = !c.proxy_bypass_local);
            if next.proxy_enabled {
                proxy::apply_live(false);
            }
            set_note(
                if next.proxy_bypass_local {
                    "Localhost bypass enabled."
                } else {
                    "Localhost bypass disabled."
                },
                false,
            );
        }
        ACT_PROXY_TEST => {
            proxy::trigger_test_proxy();
            set_note("Testing proxy connection...", false);
        }
        ACT_PROXY_APPLY_RECONNECT => {
            let cfg_now = config::get();
            if cfg_now.proxy_enabled && cfg_now.proxy_url.trim().is_empty() {
                set_note("Paste a proxy address first.", true);
            } else {
                proxy::apply_live(true);
                set_note("Flushed proxy cache and reconnecting Gateway...", false);
            }
        }
        ACT_DNS_SET_PROVIDER => {
            if let Some(&prov) = DnsProvider::ALL.get(action.arg as usize) {
                let _ = config::update(|c| c.custom_dns_provider = prov);
                custom_dns::on_config_changed();
                set_note(format!("DNS provider set to {}.", prov.label()), false);
            }
        }
        ACT_DNS_PASTE_V4 => match config::read_text_from_clipboard() {
            Ok(raw) => match custom_dns::parse_custom_dns_input(&raw, false) {
                Ok((p1, p2)) => {
                    let _ = config::update(|c| {
                        c.custom_dns_provider = DnsProvider::Custom;
                        c.custom_dns_v4_primary = p1.clone();
                        c.custom_dns_v4_secondary = p2.clone();
                    });
                    custom_dns::on_config_changed();
                    set_note(
                        if p2.is_empty() {
                            format!("Custom IPv4 DNS set to {p1}.")
                        } else {
                            format!("Custom IPv4 DNS set to {p1}, {p2}.")
                        },
                        false,
                    );
                }
                Err(e) => set_note(e, true),
            },
            Err(e) => set_note(e, true),
        },
        ACT_DNS_PASTE_V6 => match config::read_text_from_clipboard() {
            Ok(raw) => match custom_dns::parse_custom_dns_input(&raw, true) {
                Ok((p1, p2)) => {
                    let _ = config::update(|c| {
                        c.custom_dns_provider = DnsProvider::Custom;
                        c.custom_dns_v6_primary = p1.clone();
                        c.custom_dns_v6_secondary = p2.clone();
                    });
                    custom_dns::on_config_changed();
                    set_note(
                        if p2.is_empty() {
                            format!("Custom IPv6 DNS set to {p1}.")
                        } else {
                            format!("Custom IPv6 DNS set to {p1}, {p2}.")
                        },
                        false,
                    );
                }
                Err(e) => set_note(e, true),
            },
            Err(e) => set_note(e, true),
        },
        ACT_DNS_CLEAR_CUSTOM => {
            let _ = config::update(|c| {
                c.custom_dns_v4_primary.clear();
                c.custom_dns_v4_secondary.clear();
                c.custom_dns_v6_primary.clear();
                c.custom_dns_v6_secondary.clear();
            });
            custom_dns::on_config_changed();
            set_note("Cleared custom DNS server addresses.", false);
        }
        ACT_DNS_TOGGLE_FALLBACK => {
            let next = config::update(|c| {
                c.custom_dns_fallback_system = !c.custom_dns_fallback_system
            });
            set_note(
                if next.custom_dns_fallback_system {
                    "System DNS fallback enabled."
                } else {
                    "Strict Custom DNS mode (no system fallback)."
                },
                false,
            );
        }
        ACT_DNS_SET_TTL => {
            let mins = action.arg.clamp(1, 120);
            let _ = config::update(|c| c.custom_dns_cache_minutes = mins);
            set_note(format!("DNS cache TTL cap set to {mins}m."), false);
        }
        ACT_DNS_TEST => {
            custom_dns::run_test_async();
            set_note("Testing Custom DNS resolution for discord.com...", false);
        }
        ACT_DNS_CLEAR_CACHE => {
            let n = custom_dns::clear_cache();
            set_note(format!("Cleared {n} cached DNS record(s)."), false);
        }
        ACT_DNS_RECONNECT => {
            custom_dns::clear_cache();
            let ok = platform_spoofer::trigger_live_gateway_reconnect();
            set_note(
                if ok {
                    "Cleared DNS cache and reconnecting Gateway..."
                } else {
                    "Cleared DNS cache (Gateway reconnect unavailable yet)."
                },
                false,
            );
        }
        ACT_SS_SET_PRESET => {
            if let Some(&preset) = stereo_screenshare::ScreensharePreset::ALL.get(action.arg as usize) {
                let next = config::update(|c| preset.apply(c));
                stereo_screenshare::sync_config(&next);
                set_note(format!("Screenshare preset set to {}.", preset.label()), false);
            }
        }
        ACT_SS_TOGGLE_FLAG => {
            let next = config::update(|c| match action.arg {
                0 => c.ss_stereo_cbr = !c.ss_stereo_cbr,
                1 => c.ss_stereo_celt = !c.ss_stereo_celt,
                2 => c.ss_stereo_music = !c.ss_stereo_music,
                3 => c.ss_stereo_fullband = !c.ss_stereo_fullband,
                4 => c.ss_stereo_disable_dtx = !c.ss_stereo_disable_dtx,
                5 => c.ss_stereo_disable_fec = !c.ss_stereo_disable_fec,
                _ => {}
            });
            stereo_screenshare::sync_config(&next);
            set_note("Updated Screenshare Audio setting (applied live).", false);
        }
        ACT_SS_SET_BITRATE => {
            let kbps = action.arg;
            let next = config::update(|c| {
                c.ss_stereo_bitrate_kbps = if kbps == 0 { 0 } else { kbps.clamp(64, 510) };
            });
            stereo_screenshare::sync_config(&next);
            set_note(
                if next.ss_stereo_bitrate_kbps == 0 {
                    "Screenshare bitrate set to Native.".into()
                } else {
                    format!("Screenshare bitrate set to {} kbps.", next.ss_stereo_bitrate_kbps)
                },
                false,
            );
        }
        ACT_SS_GAIN_DELTA => {
            let delta = action.arg as i32 as i8;
            let next = config::update(|c| {
                c.ss_stereo_gain_db = (c.ss_stereo_gain_db.saturating_add(delta)).clamp(-6, 12);
            });
            stereo_screenshare::sync_config(&next);
            set_note(
                format!("Screenshare gain set to {:+} dB.", next.ss_stereo_gain_db),
                false,
            );
        }
        ACT_SS_WIDTH_DELTA => {
            let delta = action.arg as i32;
            let next = config::update(|c| {
                c.ss_stereo_width = (c.ss_stereo_width as i32 + delta).clamp(50, 150) as u16;
            });
            stereo_screenshare::sync_config(&next);
            set_note(
                format!("Screenshare stereo width set to {}%.", next.ss_stereo_width),
                false,
            );
        }
        ACT_SS_TEST_TONE => {
            stereo_screenshare::trigger_stereo_test_tone();
            set_note("Playing 1.5s L(440Hz)/R(660Hz) stereo check tone on stream...", false);
        }
        ACT_BS_SET_PRESET => {
            if let Some(&preset) = better_screenshare::BetterScreensharePreset::ALL.get(action.arg as usize) {
                let next = config::update(|c| preset.apply(c));
                better_screenshare::sync_config(&next);
                set_note(format!("Better Screenshare preset: {}.", preset.label()), false);
            }
        }
        ACT_BS_TOGGLE_OPT => {
            let next = config::update(|c| match action.arg {
                0 => c.bs_res_enabled = !c.bs_res_enabled,
                1 => c.bs_fps_enabled = !c.bs_fps_enabled,
                2 => c.bs_vbitrate_enabled = !c.bs_vbitrate_enabled,
                3 => {
                    if !c.ss_stereo_enabled {
                        c.bs_abitrate_enabled = !c.bs_abitrate_enabled;
                    }
                }
                4 => c.bs_keyframe_enabled = !c.bs_keyframe_enabled,
                5 => c.bs_hdr_enabled = !c.bs_hdr_enabled,
                6 => c.bs_audio_src_enabled = !c.bs_audio_src_enabled,
                7 => c.bs_audio_loopback = !c.bs_audio_loopback,
                8 => c.bs_dev_verbose_log = !c.bs_dev_verbose_log,
                _ => {}
            });
            better_screenshare::sync_config(&next);
            set_note("Updated Better Screenshare option.", false);
        }
        ACT_BS_SET_RES => {
            if let Some(&(w, h, lbl)) = better_screenshare::RES_PRESETS.get(action.arg as usize) {
                let next = config::update(|c| {
                    c.bs_res_enabled = true;
                    c.bs_width = w;
                    c.bs_height = h;
                });
                better_screenshare::sync_config(&next);
                set_note(format!("Target resolution set to {lbl} ({w}x{h})."), false);
            }
        }
        ACT_BS_WIDTH_DELTA => {
            let delta = action.arg as i32;
            let next = config::update(|c| {
                c.bs_res_enabled = true;
                c.bs_width = (c.bs_width as i32 + delta)
                    .clamp(better_screenshare::MIN_WIDTH as i32, better_screenshare::MAX_WIDTH as i32) as u32;
            });
            better_screenshare::sync_config(&next);
            set_note(format!("Resolution: {}x{}.", next.bs_width, next.bs_height), false);
        }
        ACT_BS_HEIGHT_DELTA => {
            let delta = action.arg as i32;
            let next = config::update(|c| {
                c.bs_res_enabled = true;
                c.bs_height = (c.bs_height as i32 + delta)
                    .clamp(better_screenshare::MIN_HEIGHT as i32, better_screenshare::MAX_HEIGHT as i32) as u32;
            });
            better_screenshare::sync_config(&next);
            set_note(format!("Resolution: {}x{}.", next.bs_width, next.bs_height), false);
        }
        ACT_BS_SET_FPS => {
            let fps = action.arg.clamp(better_screenshare::MIN_FPS, better_screenshare::MAX_FPS);
            let next = config::update(|c| {
                c.bs_fps_enabled = true;
                c.bs_fps = fps;
            });
            better_screenshare::sync_config(&next);
            set_note(format!("Target framerate set to {fps} fps."), false);
        }
        ACT_BS_FPS_DELTA => {
            let delta = action.arg as i32;
            let next = config::update(|c| {
                c.bs_fps_enabled = true;
                c.bs_fps = (c.bs_fps as i32 + delta)
                    .clamp(better_screenshare::MIN_FPS as i32, better_screenshare::MAX_FPS as i32) as u32;
            });
            better_screenshare::sync_config(&next);
            set_note(format!("Target framerate set to {} fps.", next.bs_fps), false);
        }
        ACT_BS_SET_VBITRATE => {
            let kbps = action.arg.clamp(
                better_screenshare::MIN_VBITRATE_KBPS,
                better_screenshare::MAX_VBITRATE_KBPS,
            );
            let next = config::update(|c| {
                c.bs_vbitrate_enabled = true;
                c.bs_vbitrate_kbps = kbps;
            });
            better_screenshare::sync_config(&next);
            set_note(format!("Target video bitrate set to {kbps} kbps."), false);
        }
        ACT_BS_VBITRATE_DELTA => {
            let delta = action.arg as i32;
            let next = config::update(|c| {
                c.bs_vbitrate_enabled = true;
                c.bs_vbitrate_kbps = (c.bs_vbitrate_kbps as i32 + delta).clamp(
                    better_screenshare::MIN_VBITRATE_KBPS as i32,
                    better_screenshare::MAX_VBITRATE_KBPS as i32,
                ) as u32;
            });
            better_screenshare::sync_config(&next);
            set_note(format!("Target video bitrate set to {} kbps.", next.bs_vbitrate_kbps), false);
        }
        ACT_BS_SET_ABITRATE => {
            let cfg_now = config::get();
            if cfg_now.ss_stereo_enabled {
                set_note("Audio bitrate is disabled while Stereo Screenshare Audio is ON.", true);
            } else {
                let kbps = action.arg.clamp(
                    better_screenshare::MIN_ABITRATE_KBPS,
                    better_screenshare::MAX_ABITRATE_KBPS,
                );
                let next = config::update(|c| {
                    c.bs_abitrate_enabled = true;
                    c.bs_abitrate_kbps = kbps;
                });
                better_screenshare::sync_config(&next);
                set_note(format!("Screenshare audio bitrate set to {kbps} kbps."), false);
            }
        }
        ACT_BS_SET_KEYFRAME => {
            let ms = action.arg.min(better_screenshare::MAX_KEYFRAME_MS);
            let next = config::update(|c| {
                c.bs_keyframe_enabled = true;
                c.bs_keyframe_ms = ms;
            });
            better_screenshare::sync_config(&next);
            set_note(
                if ms == 0 {
                    "Keyframe interval set to Auto (0 ms).".into()
                } else {
                    format!("Keyframe interval set to {ms} ms.")
                },
                false,
            );
        }
        ACT_BS_SET_CODEC => {
            let codec = VideoCodec::from_u32(action.arg);
            let next = config::update(|c| c.bs_codec = codec);
            better_screenshare::sync_config(&next);
            set_note(format!("Target video codec set to {}.", codec.label()), false);
        }
        ACT_BS_REFRESH_AUDIO_SRC => {
            let list = better_screenshare::refresh_audio_sources();
            set_note(format!("Found {} running window audio sources.", list.len()), false);
        }
        ACT_BS_SET_AUDIO_PID => {
            let pid = action.arg;
            let next = config::update(|c| {
                c.bs_audio_src_pid = pid;
                c.bs_audio_src_enabled = pid != 0;
            });
            better_screenshare::sync_config(&next);
            set_note(
                if pid == 0 {
                    "Audio source reset to Discord default.".into()
                } else {
                    format!("Audio source PID set to {pid}.")
                },
                false,
            );
        }
        ACT_BS_TOGGLE_METHOD => {
            let bit = action.arg & better_screenshare::METHOD_ALL;
            let next = config::update(|c| {
                c.bs_dev_methods_mask ^= bit;
            });
            better_screenshare::sync_config(&next);
            set_note(
                format!("Dev Lab method mask: 0x{:02X}.", next.bs_dev_methods_mask),
                false,
            );
        }
        ACT_BS_DUMP_LOG => {
            let n = better_screenshare::dump_trace_to_log();
            set_note(format!("Dumped {n} CBOR trace entries to leetcord.log."), false);
        }
        ACT_BS_CLEAR_TRACE => {
            better_screenshare::clear_trace();
            set_note("Cleared Dev Lab CBOR trace.", false);
        }
        ACT_REFRESH_CHANGELOG => {
            trigger_changelog_fetch(true);
            set_note("Fetching releases from github.com/99f9/leetcord...", false);
        }
        ACT_OPEN_RELEASE_INDEX => {
            let url = state_lock().lock().ok().and_then(|s| match &s.changelog_state {
                ChangelogFetchState::Loaded(list) => {
                    list.get(action.arg as usize).map(|r| r.html_url.clone())
                }
                _ => None,
            });
            open_url_in_browser(url.as_deref().unwrap_or(updater::GITHUB_RELEASES_URL));
            should_notify = false;
        }
        ACT_BACKUP_TOGGLE_LOGS => {
            let next = config::update(|c| c.backup_include_msglog = !c.backup_include_msglog);
            set_note(
                if next.backup_include_msglog {
                    "Backups will include Settings + Message Logger history"
                } else {
                    "Backups will include Settings only"
                },
                false,
            );
        }
        ACT_BACKUP_CREATE => {
            let cfg = config::get();
            let mp = msglog::store_path();
            match config::create_backup(mp.as_deref(), cfg.backup_include_msglog) {
                Ok(b) => set_note(
                    format!("Created snapshot {} ({} B)", b.filename, b.size_bytes),
                    false,
                ),
                Err(e) => set_note(e, true),
            }
        }
        ACT_BACKUP_EXPORT_DESKTOP => {
            let cfg = config::get();
            let mp = msglog::store_path();
            match config::export_backup_to_desktop(mp.as_deref(), cfg.backup_include_msglog) {
                Ok(p) => set_note(format!("Exported backup to {}", p.display()), false),
                Err(e) => set_note(e, true),
            }
        }
        ACT_BACKUP_COPY_CLIPBOARD => {
            let cfg = config::get();
            let log_txt = if cfg.backup_include_msglog {
                msglog::store_path().and_then(|p| std::fs::read_to_string(p).ok())
            } else {
                None
            };
            let bundle = config::build_backup_bundle(&cfg, log_txt.as_deref());
            match config::copy_text_to_clipboard(&bundle) {
                Ok(()) => set_note(
                    format!("Copied Leetcord backup bundle ({} bytes) to clipboard.", bundle.len()),
                    false,
                ),
                Err(e) => set_note(e, true),
            }
        }
        ACT_BACKUP_IMPORT_CLIPBOARD => match config::read_text_from_clipboard() {
            Ok(raw) => {
                let mp = msglog::store_path();
                match config::restore_backup_from_str(&raw, mp.as_deref()) {
                    Ok((restored_cfg, restored_logs)) => {
                        stereo::notify_config_changed(&restored_cfg);
                        stereo_screenshare::sync_config(&restored_cfg);
                        better_screenshare::sync_config(&restored_cfg);
                        if restored_logs {
                            msglog::reload_from_disk();
                        }
                        set_note(
                            if restored_logs {
                                "Restored Settings + Message Logger history from clipboard!"
                            } else {
                                "Restored Leetcord settings from clipboard!"
                            },
                            false,
                        );
                    }
                    Err(e) => set_note(e, true),
                }
            }
            Err(e) => set_note(e, true),
        },
        ACT_BACKUP_OPEN_FOLDER => {
            let dir = config::backups_dir();
            let _ = std::fs::create_dir_all(&dir);
            open_url_in_browser(&dir.to_string_lossy());
            should_notify = false;
        }
        ACT_BACKUP_RESTORE_INDEX => {
            let list = config::list_backups();
            if let Some(target) = list.get(action.arg as usize) {
                let mp = msglog::store_path();
                match config::restore_backup_file(&target.path, mp.as_deref()) {
                    Ok((restored_cfg, restored_logs)) => {
                        stereo::notify_config_changed(&restored_cfg);
                        stereo_screenshare::sync_config(&restored_cfg);
                        better_screenshare::sync_config(&restored_cfg);
                        if restored_logs {
                            msglog::reload_from_disk();
                        }
                        set_note(
                            format!(
                                "Restored {}{}",
                                target.filename,
                                if restored_logs { " (settings + logs)" } else { " (settings)" }
                            ),
                            false,
                        );
                    }
                    Err(e) => set_note(e, true),
                }
            }
        }
        ACT_BACKUP_DELETE_INDEX => {
            let list = config::list_backups();
            if let Some(target) = list.get(action.arg as usize) {
                match config::delete_backup_file(&target.path) {
                    Ok(()) => set_note(format!("Deleted snapshot {}", target.filename), false),
                    Err(e) => set_note(e, true),
                }
            }
        }
        ACT_BACKUP_RESET_DEFAULTS => {
            let next = config::reset_defaults();
            stereo::notify_config_changed(&next);
            stereo_screenshare::sync_config(&next);
            better_screenshare::sync_config(&next);
            proxy::apply_live(true);
            set_note("Reset all Leetcord settings to defaults (applied live).", false);
        }
        ACT_UPDATE_CHECK_NOW => {
            crate::trigger_update_check(true);
            set_note("Checking GitHub for the latest Leetcord release...", false);
        }
        ACT_UPDATE_TOGGLE_AUTO => {
            let next = config::update(|c| c.auto_update = !c.auto_update);
            set_note(
                if next.auto_update {
                    "Auto-Update enabled — future releases will stage automatically"
                } else {
                    "Auto-Update disabled — manual download only"
                },
                false,
            );
        }
        ACT_UPDATE_TOGGLE_STARTUP => {
            let next = config::update(|c| c.check_updates_on_start = !c.check_updates_on_start);
            set_note(
                if next.check_updates_on_start {
                    "Startup update check enabled"
                } else {
                    "Startup update check disabled"
                },
                false,
            );
        }
        ACT_UPDATE_STAGE_NOW => {
            crate::trigger_download_and_stage();
            set_note("Downloading and staging release archive in background...", false);
        }
        ACT_UPDATE_APPLY_RESTART => match crate::trigger_apply_and_restart() {
            Ok(()) => set_note("Applying staged update and restarting Discord Phoenix...", false),
            Err(e) => set_note(e, true),
        },
        ACT_OPEN_UPDATE_RELEASE => {
            let url = crate::update_state_snapshot()
                .available
                .map(|u| u.release_url)
                .unwrap_or_else(|| updater::GITHUB_RELEASES_URL.to_string());
            open_url_in_browser(&url);
            should_notify = false;
        }
        ACT_DISMISS_UPDATE => {
            if let Ok(mut s) = state_lock().lock() {
                s.update_dismissed = true;
            }
            if let Some(info) = crate::update_state_snapshot().available {
                crate::update_toast::dismiss_for(&info.latest_version);
            }
        }
        ACT_FONT_SET_PRESET => {
            if let Some(&(family, label, _)) = FONT_PRESETS.get(action.arg as usize) {
                config::update(|c| c.ui_font = family.to_string());
                if let Ok(mut s) = state_lock().lock() {
                    s.font_draft = family.to_string();
                    if s.search_target == SearchTarget::FontInput {
                        s.search_target = SearchTarget::None;
                        SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
                    }
                }
                set_note(format!("Leetcord settings font set to {label}."), false);
            }
        }
        ACT_FONT_FOCUS_CUSTOM => {
            if let Ok(mut s) = state_lock().lock() {
                if s.search_target == SearchTarget::FontInput {
                    let chosen = s.font_draft.trim().to_string();
                    s.search_target = SearchTarget::None;
                    SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
                    drop(s);
                    config::update(|c| c.ui_font = chosen.clone());
                    set_note(
                        if chosen.is_empty() {
                            "Restored Discord default font.".to_string()
                        } else {
                            format!("Applied custom font \"{chosen}\".")
                        },
                        false,
                    );
                } else {
                    if s.font_draft.is_empty() {
                        s.font_draft = config::get().ui_font;
                    }
                    s.search_target = SearchTarget::FontInput;
                    SEARCH_FOCUSED_FAST.store(true, Ordering::Release);
                    s.status_note =
                        "Type any installed Windows font name (e.g. JetBrains Mono, Inter) — Enter to apply, Esc to cancel."
                            .into();
                    s.status_is_error = false;
                }
            }
        }
        ACT_FONT_APPLY_CUSTOM => {
            let chosen = state_lock()
                .lock()
                .map(|mut s| {
                    if s.search_target == SearchTarget::FontInput {
                        s.search_target = SearchTarget::None;
                        SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
                    }
                    s.font_draft.trim().to_string()
                })
                .unwrap_or_default();
            config::update(|c| c.ui_font = chosen.clone());
            set_note(
                if chosen.is_empty() {
                    "Restored Discord default font.".to_string()
                } else {
                    format!("Applied custom font \"{chosen}\".")
                },
                false,
            );
        }
        ACT_FONT_PASTE_CUSTOM => match config::read_text_from_clipboard() {
            Ok(raw) => {
                let cleaned: String = raw
                    .trim()
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(48)
                    .collect();
                if cleaned.is_empty() {
                    set_note("Clipboard does not contain a font name.", true);
                } else {
                    if let Ok(mut s) = state_lock().lock() {
                        s.font_draft = cleaned.clone();
                        if s.search_target == SearchTarget::FontInput {
                            s.search_target = SearchTarget::None;
                            SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
                        }
                    }
                    config::update(|c| c.ui_font = cleaned.clone());
                    set_note(format!("Applied font \"{cleaned}\" from clipboard."), false);
                }
            }
            Err(e) => set_note(e, true),
        },
        ACT_FONT_RESET => {
            config::update(|c| {
                c.ui_font.clear();
                c.ui_font_scale_pct = 100;
            });
            if let Ok(mut s) = state_lock().lock() {
                s.font_draft.clear();
                if s.search_target == SearchTarget::FontInput {
                    s.search_target = SearchTarget::None;
                    SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
                }
            }
            set_note("Reset Leetcord settings font and text scale to default.", false);
        }
        ACT_FONT_SET_SCALE => {
            if let Some(&(pct, label, _)) = FONT_SCALES.get(action.arg as usize) {
                config::update(|c| c.ui_font_scale_pct = pct);
                set_note(format!("Leetcord settings text scale set to {label}."), false);
            }
        }
        _ => {}
    }

    if should_notify {
        unsafe {
            gpui::notify_user_settings(app);
        }
    }
}

// ============================================================================
// Entrypoint called by `hook_section_main` for any of the 5 Sidebar Tabs
// ============================================================================

pub unsafe fn render_native_tab(out_ptr: *mut u8, tab_idx: usize) -> *mut u8 {
    gpui::begin_frame_click_pool();

    // Auto-load Changelog from GitHub the first time the user opens the Changelog tab
    if tab_idx == TAB_CHANGELOG {
        let should_fetch = state_lock()
            .lock()
            .map(|s| matches!(s.changelog_state, ChangelogFetchState::Idle))
            .unwrap_or(false);
        if should_fetch {
            trigger_changelog_fetch(false);
        }
    }

    let cfg = config::get();
    set_active_font_scale(cfg.ui_font_scale_pct);
    let pal = ThemePalette::for_theme(UiTheme::CalInk);
    let sec_gap = 20.0;

    let (
        search,
        search_target,
        font_draft,
        filter,
        show_offsets,
        update_dismissed,
        expanded_settings,
        msglog_show_history,
        msglog_history_filter,
        msglog_history_hide_bots,
        msglog_history_search,
        msglog_history_page,
        changelog_state,
        status_note,
        status_is_error,
        offsets_opt,
    ) = {
        let s = state_lock().lock().unwrap();
        (
            s.search.clone(),
            s.search_target,
            s.font_draft.clone(),
            s.filter,
            s.show_offsets,
            s.update_dismissed,
            s.expanded_settings,
            s.msglog_show_history,
            s.msglog_history_filter,
            s.msglog_history_hide_bots,
            s.msglog_history_search.clone(),
            s.msglog_history_page,
            s.changelog_state.clone(),
            s.status_note.clone(),
            s.status_is_error,
            s.offsets.clone(),
        )
    };

    let upd_state = crate::update_state_snapshot();

    // Critical mandatory update lock screen
    if let Some(ref info) = upd_state.available {
        if info.importance == UpdateImportance::Critical {
            let lock_root = build_critical_update_lock(&pal, info, &upd_state).font_family(&cfg.ui_font);
            return lock_root.write_into_any_element(out_ptr);
        }
    }

    // Native open Settings canvas (inherits selected custom font across all Leetcord tabs)
    let mut root = Div::new()
        .flex_col()
        .w_full()
        .gap(sec_gap)
        .pb(32.0)
        .font_family(&cfg.ui_font);

    // Optional dismissible update banner (only when not already on Updater tab)
    if !update_dismissed && tab_idx != TAB_UPDATER {
        if let Some(ref info) = upd_state.available {
            if info.importance == UpdateImportance::Recommended
                && !crate::update_toast::is_dismissed_for(&info.latest_version)
            {
                let mut msg_col = Div::new()
                    .flex_col()
                    .gap(2.0)
                    .flex_1()
                    .min_w_0()
                    .child_div(txt(
                        &format!(
                            "Leetcord {} is available (installed: {})",
                            info.latest_version, info.current_version
                        ),
                        pal.text,
                        13.5,
                        18.0,
                    ));
                if let Some(ref m) = info.message {
                    msg_col = msg_col.child_div(txt(m, pal.text_secondary, 12.0, 16.0));
                }
                let mut act_row = Div::new().flex_row().items_center().gap(6.0).shrink_0();
                if upd_state.staged_version.is_some() {
                    act_row = act_row.child_button(ManaButton::new(
                        "lc-ban-restart",
                        "Restart & Apply",
                        ButtonVariant::Primary,
                        ButtonSize::Sm,
                        Some(ClickAction {
                            kind: ACT_UPDATE_APPLY_RESTART,
                            arg: 0,
                        }),
                    ));
                } else {
                    act_row = act_row.child_button(ManaButton::new(
                        "lc-ban-upd",
                        "Open Updater",
                        ButtonVariant::Primary,
                        ButtonSize::Sm,
                        Some(ClickAction {
                            kind: ACT_SWITCH_SIDEBAR_TAB,
                            arg: TAB_UPDATER as u32,
                        }),
                    ));
                }
                act_row = act_row.child_button(ManaButton::new(
                    "lc-ban-dim",
                    "Dismiss",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction {
                        kind: ACT_DISMISS_UPDATE,
                        arg: 0,
                    }),
                ));

                let banner = Div::new()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .w_full()
                    .px(14.0)
                    .py(10.0)
                    .rounded(10.0)
                    .bg(pal.surface)
                    .border(1.0)
                    .border_color(pal.accent_border)
                    .border_l(3.0)
                    .child_div(msg_col)
                    .child_div(act_row);
                root = root.child_div(banner);
            }
        }
    }

    // Subtle live toast feedback bar (when an action just occurred)
    if !status_note.is_empty() {
        let (dot_c, bd_c, fg_c) = if status_is_error {
            (pal.rose, pal.rose_border, pal.rose)
        } else {
            (pal.accent, pal.accent_border, pal.text)
        };
        let toast = Div::new()
            .flex_row()
            .items_center()
            .gap(8.0)
            .w_full()
            .px(12.0)
            .py(8.0)
            .rounded(8.0)
            .bg(pal.surface)
            .border(1.0)
            .border_color(bd_c)
            .child_div(
                Div::new()
                    .w_px(6.0)
                    .h_px(6.0)
                    .rounded(9999.0)
                    .bg(dot_c)
                    .shrink_0(),
            )
            .child_div(txt(&status_note, fg_c, 12.5, 16.5));
        root = root.child_div(toast);
    }

    // Render the exact native sidebar tab's page directly on the open canvas
    let body = match tab_idx {
        TAB_PLUGINS => build_plugins_page(
            &pal,
            &cfg,
            &search,
            search_target,
            filter,
            expanded_settings,
            msglog_show_history,
            msglog_history_filter,
            msglog_history_hide_bots,
            &msglog_history_search,
            msglog_history_page,
        ),
        TAB_CHANGELOG => build_changelog_page(&pal, &changelog_state),
        TAB_BACKUP => build_backup_page(&pal, &cfg),
        TAB_UPDATER => build_updater_page(&pal, &cfg, &upd_state),
        _ => build_home_page(
            &pal,
            &cfg,
            offsets_opt.as_ref(),
            show_offsets,
            &upd_state,
            search_target == SearchTarget::FontInput,
            &font_draft,
        ),
    };
    root = root.child_div(body);

    root.write_into_any_element(out_ptr)
}

// ============================================================================
// TAB 0: HOME (Open Discord Settings Layout + Architectural Telemetry)
// ============================================================================

unsafe fn build_home_page(
    p: &ThemePalette,
    cfg: &LeetcordConfig,
    offsets_opt: Option<&SettingsOffsets>,
    show_offsets: bool,
    upd: &crate::UpdateRuntimeState,
    font_input_focused: bool,
    font_draft: &str,
) -> Div {
    let mut page = Div::new().flex_col().w_full().gap(20.0);

    let st_stats = stereo::status_snapshot();
    let ml_stats = msglog::stats_snapshot();
    let ty_stats = silent_typing::stats_snapshot();
    let nt_stats = no_telemetry::stats_snapshot();
    let ps_stats = platform_spoofer::stats_snapshot();
    let fv_stats = fake_mute_deafen::stats_snapshot();
    let sc_stats = silent_call::stats_snapshot();
    let fu_stats = follow_user::stats_snapshot();
    let px_stats = proxy::stats_snapshot();
    let nm_stats = crate::native_menu::stats_snapshot();
    let (set_active, set_total) = crate::settings_hooks_counts();
    let (host_ver, host_path) = crate::host_exe_info();

    let bs_stats = better_screenshare::stats_snapshot();
    let total_hooks_on = set_active
        + st_stats.hooks_active
        + ml_stats.hooks_active
        + ty_stats.hooks_active
        + nt_stats.hooks_active
        + ps_stats.hooks_active
        + fv_stats.hooks_active
        + sc_stats.hooks_active
        + fu_stats.hooks_active
        + px_stats.hooks_active
        + nm_stats.hooks_active
        + (bs_stats.hook_active as u32);
    let total_hooks_all = set_total
        + st_stats.hooks_total
        + ml_stats.hooks_total
        + ty_stats.hooks_total
        + nt_stats.hooks_total
        + ps_stats.hooks_total
        + fv_stats.hooks_total
        + sc_stats.hooks_total
        + fu_stats.hooks_total
        + px_stats.hooks_total
        + nm_stats.hooks_total
        + 1;
    let active_plugins = (cfg.stereo_enabled as u32)
        + (cfg.msglog_enabled as u32)
        + (cfg.silent_typing_enabled as u32)
        + (cfg.no_telemetry_enabled as u32)
        + (cfg.platform_spoofer_enabled as u32)
        + (cfg.fake_voice_enabled as u32)
        + (cfg.silent_call_enabled as u32)
        + (cfg.follow_user_enabled as u32)
        + (cfg.proxy_enabled as u32)
        + (cfg.custom_dns_enabled as u32)
        + (cfg.ss_stereo_enabled as u32)
        + (cfg.bs_enabled as u32);
    let logged_total = ml_stats.deleted_count + ml_stats.edited_count;

    let (off_val, off_sub, off_dot) = match offsets_opt {
        Some(o) => (
            format!("{}/{}", o.resolved_count(), SettingsOffsets::TOTAL_COUNT),
            format!("{} · {} ms", o.source.display_label(), o.scan_ms),
            p.emerald,
        ),
        None => ("0/18".into(), "Not resolved".into(), p.rose),
    };

    // Page Heading (clean Discord style)
    let hdr_right = Div::new()
        .flex_row()
        .items_center()
        .gap(8.0)
        .shrink_0()
        .child_div(status_pill(
            p.emerald,
            p.emerald,
            p.emerald_soft,
            p.emerald_border,
            "INJECTED",
        ))
        .child_button(ManaButton::new(
            "lc-hm-gh",
            "GitHub · 99f9",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_OPEN_GITHUB,
                arg: 0,
            }),
        ));

    page = page.child_div(page_heading(
        p,
        "Leetcord",
        &format!("v{} · Discord Phoenix {}", updater::APP_VERSION, host_ver),
        Some(hdr_right),
    ));

    // Compact 4-Metric Summary Strip
    let kpis = Div::new()
        .flex_row()
        .flex_wrap()
        .w_full()
        .gap(10.0)
        .child_div(stat_tile(
            p,
            "PLUGINS",
            &format!("{active_plugins} / {}", REAL_PLUGINS.len()),
            if active_plugins == REAL_PLUGINS.len() as u32 {
                "All enabled"
            } else {
                "Some disabled"
            },
            if active_plugins > 0 { p.emerald } else { p.amber },
        ))
        .child_div(stat_tile(
            p,
            "HOOKS",
            &format!("{total_hooks_on} / {total_hooks_all}"),
            "Settings · Audio · Chat · Privacy",
            if total_hooks_on == total_hooks_all { p.emerald } else { p.amber },
        ))
        .child_div(stat_tile(p, "OFFSETS", &off_val, &off_sub, off_dot))
        .child_div(stat_tile(
            p,
            "MESSAGE LOGS",
            &format!("{logged_total}"),
            &format!("{} del · {} edit", ml_stats.deleted_count, ml_stats.edited_count),
            p.accent,
        ));
    page = page.child_div(kpis);

    page = page.child_div(divider(p));

    page = page.child_div(section_title(
        p,
        "Status",
        None,
    ));

    let stereo_br_label = if cfg.stereo_bitrate_kbps == 0 {
        format!("Auto ({} kbps)", st_stats.discord_bitrate_kbps)
    } else {
        format!("{} kbps", cfg.stereo_bitrate_kbps)
    };
    let stereo_sub = format!(
        "{} · {} · Gain {:+} dB · {}/{} hooks{}",
        if st_stats.legacy_conflict {
            "CONFLICT (standalone phoenix_stereo_hook.dll loaded)"
        } else if st_stats.in_call {
            if st_stats.true_stereo { "In call (stereo)" } else { "In call" }
        } else if st_stats.waiting_media {
            "Waiting for voice call"
        } else if cfg.stereo_enabled {
            "Ready"
        } else {
            "Disabled"
        },
        stereo_br_label,
        cfg.stereo_gain_db,
        st_stats.hooks_active,
        st_stats.hooks_total,
        if st_stats.clipping { " · Limiting" } else { "" }
    );
    let ml_sub = format!(
        "{} · {} saved · {}/{} hooks",
        cfg.msglog_delete_style.label(),
        ml_stats.persisted_count,
        ml_stats.hooks_active,
        ml_stats.hooks_total
    );
    let ty_sub = format!(
        "{} · {} blocked · {}/{} hooks",
        if cfg.silent_typing_default_hidden { "Hidden by default" } else { "Allowlist mode" },
        ty_stats.blocked_outgoing,
        ty_stats.hooks_active,
        ty_stats.hooks_total
    );
    let nt_sub = format!(
        "{} blocked ({} science · {} metrics · {} sentry) · {}/{} hooks",
        nt_stats.total_blocked(),
        nt_stats.blocked_science,
        nt_stats.blocked_metrics,
        nt_stats.blocked_sentry,
        nt_stats.hooks_active,
        nt_stats.hooks_total
    );
    let upd_sub = if let Some(ref sv) = upd.staged_version {
        format!("Update {sv} ready to install on restart.")
    } else if let Some(ref info) = upd.available {
        format!("{} -> {} available.", info.current_version, info.latest_version)
    } else {
        format!(
            "Auto-update {} · {}",
            if cfg.auto_update { "on" } else { "off" },
            upd.last_status
        )
    };

    let pipelines = Div::new()
        .flex_col()
        .w_full()
        .gap(6.0)
        .child_div(open_setting_row(
            p,
            Some(if cfg.stereo_enabled { p.emerald } else { p.text_muted }),
            "Phoenix Stereo",
            &stereo_sub,
            Some((
                if cfg.stereo_enabled { "ON" } else { "OFF" },
                if cfg.stereo_enabled { p.emerald } else { p.text_muted },
                if cfg.stereo_enabled { p.emerald_soft } else { p.surface_elevated },
                if cfg.stereo_enabled { p.emerald_border } else { p.border },
            )),
            Some(ManaButton::new(
                "lc-hm-st",
                "Settings",
                ButtonVariant::Secondary,
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_JUMP_PLUGIN_SETTINGS,
                    arg: 0,
                }),
            )),
        ))
        .child_div(open_setting_row(
            p,
            Some(if cfg.msglog_enabled { p.emerald } else { p.text_muted }),
            "Message Logger",
            &ml_sub,
            Some((
                if cfg.msglog_enabled { "ON" } else { "OFF" },
                if cfg.msglog_enabled { p.emerald } else { p.text_muted },
                if cfg.msglog_enabled { p.emerald_soft } else { p.surface_elevated },
                if cfg.msglog_enabled { p.emerald_border } else { p.border },
            )),
            Some(ManaButton::new(
                "lc-hm-ml",
                "Settings",
                ButtonVariant::Secondary,
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_JUMP_PLUGIN_SETTINGS,
                    arg: 1,
                }),
            )),
        ))
        .child_div(open_setting_row(
            p,
            Some(if cfg.silent_typing_enabled { p.emerald } else { p.text_muted }),
            "Silent Typing",
            &ty_sub,
            Some((
                if cfg.silent_typing_enabled { "ON" } else { "OFF" },
                if cfg.silent_typing_enabled { p.emerald } else { p.text_muted },
                if cfg.silent_typing_enabled { p.emerald_soft } else { p.surface_elevated },
                if cfg.silent_typing_enabled { p.emerald_border } else { p.border },
            )),
            Some(ManaButton::new(
                "lc-hm-ty",
                "Settings",
                ButtonVariant::Secondary,
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_JUMP_PLUGIN_SETTINGS,
                    arg: 2,
                }),
            )),
        ))
        .child_div(open_setting_row(
            p,
            Some(if cfg.no_telemetry_enabled { p.emerald } else { p.text_muted }),
            "No Telemetry",
            &nt_sub,
            Some((
                if cfg.no_telemetry_enabled { "ON" } else { "OFF" },
                if cfg.no_telemetry_enabled { p.emerald } else { p.text_muted },
                if cfg.no_telemetry_enabled { p.emerald_soft } else { p.surface_elevated },
                if cfg.no_telemetry_enabled { p.emerald_border } else { p.border },
            )),
            Some(ManaButton::new(
                "lc-hm-nt",
                "Settings",
                ButtonVariant::Secondary,
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_JUMP_PLUGIN_SETTINGS,
                    arg: 3,
                }),
            )),
        ))
        .child_div(open_setting_row(
            p,
            Some(if upd.available.is_some() || upd.staged_version.is_some() { p.amber } else { p.emerald }),
            "Updater",
            &upd_sub,
            Some((
                if upd.staged_version.is_some() {
                    "READY"
                } else if upd.available.is_some() {
                    "UPDATE"
                } else {
                    "UP TO DATE"
                },
                if upd.available.is_some() || upd.staged_version.is_some() { p.amber } else { p.emerald },
                if upd.available.is_some() || upd.staged_version.is_some() { p.amber_soft } else { p.emerald_soft },
                if upd.available.is_some() || upd.staged_version.is_some() { p.amber_border } else { p.emerald_border },
            )),
            Some(ManaButton::new(
                "lc-hm-upd",
                "Open",
                ButtonVariant::Secondary,
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_SWITCH_SIDEBAR_TAB,
                    arg: TAB_UPDATER as u32,
                }),
            )),
        ));
    page = page.child_div(pipelines);

    page = page.child_div(divider(p));

    // Section: Fonts & Typography (Native GPUI `font_family` + text scale)
    let active_font_label = if cfg.ui_font.trim().is_empty() {
        "Discord Default (gg sans)"
    } else {
        cfg.ui_font.trim()
    };
    page = page.child_div(section_title(
        p,
        "Fonts & Typography",
        Some(&format!(
            "Active font: {active_font_label} · Scale: {}% · Applies live across Leetcord Settings.",
            cfg.ui_font_scale_pct
        )),
    ));

    let mut font_card = Div::new()
        .flex_col()
        .w_full()
        .gap(12.0)
        .p(14.0)
        .rounded(10.0)
        .bg(p.surface)
        .border(1.0)
        .border_color(p.border);

    // Preset family pills
    let mut preset_row = Div::new().flex_row().flex_wrap().items_center().gap(6.0).w_full();
    for (idx, &(family, label, btn_id)) in FONT_PRESETS.iter().enumerate() {
        let is_selected = cfg.ui_font.trim().eq_ignore_ascii_case(family);
        preset_row = preset_row.child_button(ManaButton::new(
            btn_id,
            label,
            if is_selected {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_FONT_SET_PRESET,
                arg: idx as u32,
            }),
        ));
    }
    font_card = font_card.child_div(preset_row);

    // Custom Windows font input row
    let draft_display = if font_input_focused {
        if font_draft.is_empty() {
            "Type installed font name...|".to_string()
        } else {
            format!("{font_draft}|")
        }
    } else if !font_draft.is_empty() {
        font_draft.to_string()
    } else if !cfg.ui_font.is_empty() {
        cfg.ui_font.clone()
    } else {
        "Custom Windows font (e.g. JetBrains Mono, Inter, Bahnschrift)".to_string()
    };
    let custom_box = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(8.0)
        .w_full()
        .px(10.0)
        .py(8.0)
        .rounded(8.0)
        .bg(p.bg)
        .border(1.0)
        .border_color(if font_input_focused {
            p.accent
        } else {
            p.border_strong
        })
        .child_div(
            Div::new().flex_1().min_w_0().child_div(txt(
                &draft_display,
                if font_input_focused || !cfg.ui_font.is_empty() || !font_draft.is_empty() {
                    p.text
                } else {
                    p.text_muted
                },
                12.5,
                16.0,
            )),
        )
        .child_div(
            Div::new()
                .flex_row()
                .items_center()
                .gap(6.0)
                .shrink_0()
                .child_button(ManaButton::new(
                    "lc-fnt-type",
                    if font_input_focused { "Done" } else { "Type Font" },
                    if font_input_focused {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    ButtonSize::Sm,
                    Some(ClickAction {
                        kind: ACT_FONT_FOCUS_CUSTOM,
                        arg: 0,
                    }),
                ))
                .child_button(ManaButton::new(
                    "lc-fnt-apply",
                    "Apply",
                    ButtonVariant::Primary,
                    ButtonSize::Sm,
                    Some(ClickAction {
                        kind: ACT_FONT_APPLY_CUSTOM,
                        arg: 0,
                    }),
                ))
                .child_button(ManaButton::new(
                    "lc-fnt-paste",
                    "Paste",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction {
                        kind: ACT_FONT_PASTE_CUSTOM,
                        arg: 0,
                    }),
                ))
                .child_button(ManaButton::new(
                    "lc-fnt-reset",
                    "Reset",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction {
                        kind: ACT_FONT_RESET,
                        arg: 0,
                    }),
                )),
        );
    font_card = font_card.child_div(custom_box);

    // Text Scale selector row
    let mut scale_btns = Div::new().flex_row().items_center().gap(6.0).shrink_0();
    for (idx, &(pct, label, btn_id)) in FONT_SCALES.iter().enumerate() {
        let selected = cfg.ui_font_scale_pct == pct;
        scale_btns = scale_btns.child_button(ManaButton::new(
            btn_id,
            label,
            if selected {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_FONT_SET_SCALE,
                arg: idx as u32,
            }),
        ));
    }
    let scale_row = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(12.0)
        .w_full()
        .child_div(
            Div::new()
                .flex_col()
                .gap(2.0)
                .flex_1()
                .min_w_0()
                .child_div(txt("Settings Text Scale", p.text, 13.5, 18.0))
                .child_div(txt(
                    "Adjust heading, body, and label readability inside Leetcord Settings.",
                    p.text_secondary,
                    12.0,
                    16.0,
                )),
        )
        .child_div(scale_btns);
    font_card = font_card.child_div(scale_row);

    // Live Typography Preview Box
    let preview_family = if cfg.ui_font.trim().is_empty() {
        "gg sans"
    } else {
        cfg.ui_font.trim()
    };
    let preview = Div::new()
        .flex_col()
        .w_full()
        .gap(4.0)
        .p(12.0)
        .rounded(8.0)
        .bg(p.console_bg)
        .border(1.0)
        .border_color(p.border_strong)
        .child_div(txt_with_font(
            &format!("LIVE PREVIEW · {preview_family} ({}%)", cfg.ui_font_scale_pct),
            "gg sans mono",
            p.accent,
            10.5,
            14.0,
        ))
        .child_div(txt(
            "The quick brown fox jumps over the lazy dog — 0123456789",
            p.text,
            14.0,
            19.0,
        ))
        .child_div(txt_with_font(
            "rva=0x008e6af0  opus=510kbps  stereo=2ch  hooks=100%  [gg sans mono]",
            "gg sans mono",
            p.console_text,
            11.5,
            15.5,
        ));
    font_card = font_card.child_div(preview);

    page = page.child_div(font_card);

    page = page.child_div(divider(p));

    // Section: Host Binary & Auto-Offset Finder
    let host_short = if host_path.len() > 64 {
        format!("...{}", &host_path[host_path.len() - 61..])
    } else if host_path.is_empty() {
        "Discord Phoenix".into()
    } else {
        host_path
    };
    page = page.child_div(open_setting_row(
        p,
        Some(p.blue),
        &format!("Host Client · Discord Phoenix v{host_ver} (PID {})", crate::current_pid()),
        &host_short,
        None,
        Some(ManaButton::new(
            "lc-hm-off",
            if show_offsets { "Hide Offsets" } else { "Inspect Offsets" },
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_TOGGLE_OFFSETS,
                arg: 0,
            }),
        )),
    ));

    if show_offsets {
        let mut cons = Div::new()
            .flex_col()
            .w_full()
            .gap(6.0)
            .p(14.0)
            .rounded(10.0)
            .bg(p.console_bg)
            .border(1.0)
            .border_color(p.border_strong);

        let cons_hdr = Div::new()
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .child_div(txt("AUTO-OFFSET FINDER · LIVE RUNTIME TABLE", p.accent, 11.0, 14.0))
            .child_button(ManaButton::new(
                "lc-off-rescan",
                "Re-scan Binary",
                ButtonVariant::Secondary,
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_RESCAN_OFFSETS,
                    arg: 0,
                }),
            ));
        cons = cons.child_div(cons_hdr);

        if let Some(o) = offsets_opt {
            let lines = [
                format!(
                    "version={}  source={}  scan={}ms  resolved={}/{}",
                    o.version,
                    o.source.display_label(),
                    o.scan_ms,
                    o.resolved_count(),
                    SettingsOffsets::TOTAL_COUNT
                ),
                format!(
                    "settings: cat=0x{:x} pred=0x{:x} hdr=0x{:x} title=0x{:x} main=0x{:x} (+0x{:x})",
                    o.category_table_rva,
                    o.section_visible_pred_rva,
                    o.category_header_render_rva,
                    o.section_title_rva,
                    o.section_main_rva,
                    o.section_id_offset
                ),
                format!(
                    "gpui:     div=0x{:x} into_any=0x{:x} ss_any=0x{:x} push=0x{:x} shift=+0x{:x}",
                    o.gpui_div_rva,
                    o.div_into_any_rva,
                    o.shared_string_into_any_rva,
                    o.div_push_any_rva,
                    o.style_shift
                ),
                format!(
                    "mana:     text=0x{:x} btn=0x{:x} (v=+0x{:x} s=+0x{:x} clk=+0x{:x}) notify=0x{:x}",
                    o.mana_text_new_rva,
                    o.mana_button_new_rva,
                    o.mana_button_variant_off,
                    o.mana_button_size_off,
                    o.mana_button_on_click_off,
                    o.app_notify_rva
                ),
            ];
            for line in lines {
                cons = cons.child_div(txt_with_font(&line, "gg sans mono", p.console_text, 11.5, 16.0));
            }
        }
        page = page.child_div(cons);
    }

    page = page.child_div(divider(p));

    // Quiet Quick Actions Row
    let quick = Div::new()
        .flex_row()
        .flex_wrap()
        .gap(8.0)
        .child_button(ManaButton::new(
            "lc-qa-plg",
            "Manage Plugins",
            ButtonVariant::Primary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_SWITCH_SIDEBAR_TAB,
                arg: TAB_PLUGINS as u32,
            }),
        ))
        .child_button(ManaButton::new(
            "lc-qa-bkp",
            "Backup Settings",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_BACKUP_CREATE,
                arg: 0,
            }),
        ))
        .child_button(ManaButton::new(
            "lc-qa-chk",
            "Check Updates",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_UPDATE_CHECK_NOW,
                arg: 0,
            }),
        ));
    page = page.child_div(quick);

    page
}

// ============================================================================
// TAB 1: PLUGINS (Vencord-Inspired UX on Discord Native Canvas · Real Modules Only)
// ============================================================================

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
unsafe fn build_plugins_page(
    p: &ThemePalette,
    cfg: &LeetcordConfig,
    search: &str,
    search_target: SearchTarget,
    filter: PluginFilter,
    expanded_settings: Option<&'static str>,
    msglog_show_history: bool,
    msglog_history_filter: u32,
    msglog_history_hide_bots: bool,
    msglog_history_search: &str,
    msglog_history_page: usize,
) -> Div {
    let search_focused = search_target == SearchTarget::Plugins;
    let mut page = Div::new().flex_col().w_full().gap(16.0);

    let enabled_n = (cfg.stereo_enabled as usize)
        + (cfg.msglog_enabled as usize)
        + (cfg.silent_typing_enabled as usize)
        + (cfg.no_telemetry_enabled as usize)
        + (cfg.platform_spoofer_enabled as usize)
        + (cfg.fake_voice_enabled as usize)
        + (cfg.silent_call_enabled as usize)
        + (cfg.follow_user_enabled as usize)
        + (cfg.proxy_enabled as usize)
        + (cfg.custom_dns_enabled as usize)
        + (cfg.ss_stereo_enabled as usize)
        + (cfg.bs_enabled as usize);
    page = page.child_div(page_heading(
        p,
        "Plugins",
        "",
        Some(micro_chip(
            &format!("{enabled_n}/{} ENABLED", REAL_PLUGINS.len()),
            p.accent,
            p.accent_soft,
            p.accent_border,
        )),
    ));

    // Clean Inset Search Input + Segmented Filter Pills (directly on canvas)
    let search_display = if search.is_empty() {
        if search_focused {
            "Type to filter plugins... |".to_string()
        } else {
            "Search plugins...".to_string()
        }
    } else if search_focused {
        format!("{search}|")
    } else {
        search.to_string()
    };

    let mut search_bar = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(10.0)
        .w_full()
        .px(12.0)
        .py(8.0)
        .rounded(8.0)
        .bg(p.surface)
        .border(if search_focused { 1.5 } else { 1.0 })
        .border_color(if search_focused { p.accent } else { p.border })
        .child_div(
            Div::new()
                .flex_1()
                .min_w_0()
                .child_div(txt(
                    &search_display,
                    if search.is_empty() && !search_focused {
                        p.text_muted
                    } else {
                        p.text
                    },
                    13.0,
                    18.0,
                )),
        );

    let mut search_btns = Div::new().flex_row().items_center().gap(6.0).shrink_0();
    if !search.is_empty() {
        search_btns = search_btns.child_button(ManaButton::new(
            "lc-srch-clr",
            "Clear",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_CLEAR_SEARCH,
                arg: 0,
            }),
        ));
    }
    search_btns = search_btns.child_button(ManaButton::new(
        "lc-srch-foc",
        if search_focused { "Done" } else { "Search" },
        if search_focused {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Secondary
        },
        ButtonSize::Sm,
        Some(ClickAction {
            kind: ACT_TOGGLE_SEARCH_FOCUS,
            arg: 0,
        }),
    ));
    search_bar = search_bar.child_div(search_btns);
    page = page.child_div(search_bar);

    let mut flt_row = Div::new().flex_row().items_center().gap(6.0).flex_wrap();
    for f in PluginFilter::ALL {
        let on = f == filter;
        flt_row = flt_row.child_button(ManaButton::new(
            f.btn_id(),
            f.label(),
            if on { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_SET_FILTER,
                arg: f as u32,
            }),
        ));
    }
    page = page.child_div(flt_row);

    // Real Plugin Cards (styled like Discord Connected Apps cards + Vencord toggle/settings UX)
    let q = search.trim().to_ascii_lowercase();
    let mut shown = 0usize;

    for (idx, plg) in REAL_PLUGINS.iter().enumerate() {
        let enabled = match plg.id {
            "phoenix-stereo" => cfg.stereo_enabled,
            "message-logger" => cfg.msglog_enabled,
            "silent-typing" => cfg.silent_typing_enabled,
            "no-telemetry" => cfg.no_telemetry_enabled,
            "platform-spoofer" => cfg.platform_spoofer_enabled,
            "fake-mute-deafen" => cfg.fake_voice_enabled,
            "silent-call" => cfg.silent_call_enabled,
            "follow-user" => cfg.follow_user_enabled,
            "proxy" => cfg.proxy_enabled,
            "custom-dns" => cfg.custom_dns_enabled,
            "stereo-screenshare" => cfg.ss_stereo_enabled,
            "better-screenshare" => cfg.bs_enabled,
            _ => false,
        };
        let cat_ok = match filter {
            PluginFilter::All => true,
            PluginFilter::Enabled => enabled,
            PluginFilter::Audio => plg.category == "Audio",
            PluginFilter::Video => plg.category == "Video",
            PluginFilter::Chat => plg.category == "Chat",
            PluginFilter::Privacy => plg.category == "Privacy",
        };
        let q_ok = q.is_empty()
            || plg.title.to_ascii_lowercase().contains(&q)
            || plg.description.to_ascii_lowercase().contains(&q)
            || plg.category.to_ascii_lowercase().contains(&q)
            || plg.author.to_ascii_lowercase().contains(&q);
        if !cat_ok || !q_ok {
            continue;
        }
        shown += 1;

        let is_expanded = expanded_settings == Some(plg.id);
        let live_meta = match plg.id {
            "phoenix-stereo" => {
                let st = stereo::status_snapshot();
                let br_lbl = if cfg.stereo_bitrate_kbps == 0 {
                    format!("Auto ({}k)", st.discord_bitrate_kbps)
                } else {
                    format!("{} kbps", cfg.stereo_bitrate_kbps)
                };
                if st.legacy_conflict {
                    "CONFLICT · standalone phoenix_stereo_hook.dll is loaded (restart without it)".to_string()
                } else {
                    format!(
                        "{}/{} hooks · {} {} · Gain {:+} dB · W {}%{}",
                        st.hooks_active,
                        st.hooks_total,
                        br_lbl,
                        if cfg.stereo_cbr { "CBR" } else { "CVBR" },
                        cfg.stereo_gain_db,
                        cfg.stereo_width,
                        if st.clipping { " · LIMITING" } else { "" }
                    )
                }
            }
            "message-logger" => {
                let ml = msglog::stats_snapshot();
                format!(
                    "{}/{} hooks · {} · {} del · {} edit · {} saved",
                    ml.hooks_active,
                    ml.hooks_total,
                    cfg.msglog_delete_style.label(),
                    ml.deleted_count,
                    ml.edited_count,
                    ml.persisted_count
                )
            }
            "silent-typing" => {
                let ty = silent_typing::stats_snapshot();
                format!(
                    "{}/{} hooks · {} blocked{}",
                    ty.hooks_active,
                    ty.hooks_total,
                    ty.blocked_outgoing,
                    if cfg.silent_typing_hide_others {
                        format!(" · {} hidden", ty.blocked_incoming)
                    } else {
                        String::new()
                    }
                )
            }
            "no-telemetry" => {
                let nt = no_telemetry::stats_snapshot();
                format!(
                    "{}/{} hooks · {} science · {} metrics · {} sentry blocked",
                    nt.hooks_active,
                    nt.hooks_total,
                    nt.blocked_science,
                    nt.blocked_metrics,
                    nt.blocked_sentry
                )
            }
            "platform-spoofer" => {
                let ps = platform_spoofer::stats_snapshot();
                let st = if ps.pending_reidentify {
                    "Re-identifying...".to_string()
                } else if let Some(live) = ps.last_live_platform {
                    format!("Live: {}", live.label())
                } else {
                    format!("Target: {}", cfg.platform_spoofer_target.label())
                };
                format!(
                    "{}/{} hooks · {st} · {} live IDENTIFYs",
                    ps.hooks_active, ps.hooks_total, ps.identify_spoofed_count
                )
            }
            "fake-mute-deafen" => {
                let fv = fake_mute_deafen::stats_snapshot();
                format!(
                    "{}/{} hooks · {} packets spoofed",
                    fv.hooks_active, fv.hooks_total, fv.spoofed_packets
                )
            }
            "silent-call" => {
                let sc = silent_call::stats_snapshot();
                format!(
                    "{}/{} hooks · {} rings silenced",
                    sc.hooks_active, sc.hooks_total, sc.silenced_calls
                )
            }
            "follow-user" => {
                let fu = follow_user::stats_snapshot();
                let tgt = if cfg.follow_user_target_id.is_empty() {
                    "No target".to_string()
                } else {
                    format!("Target {}", cfg.follow_user_target_id)
                };
                format!(
                    "{}/{} hooks · {tgt} · {} jumps",
                    fu.hooks_active, fu.hooks_total, fu.follow_jumps
                )
            }
            "proxy" => {
                let px = proxy::stats_snapshot();
                let addr = proxy::mask_proxy_for_display(&cfg.proxy_url);
                format!(
                    "{}/{} hooks · {addr} · {} routed",
                    px.hooks_active, px.hooks_total, px.proxied_count
                )
            }
            "custom-dns" => {
                let dns = custom_dns::stats_snapshot();
                let srvs = custom_dns::active_servers_summary(cfg);
                format!(
                    "{}/{} hooks · {} ({srvs}) · {} resolved · {} cached",
                    dns.hooks_active,
                    dns.hooks_total,
                    cfg.custom_dns_provider.label(),
                    dns.resolved_count,
                    dns.cache_entries
                )
            }
            "stereo-screenshare" => {
                let ss = stereo_screenshare::stats_snapshot();
                let br = if cfg.ss_stereo_bitrate_kbps == 0 {
                    "Native".to_string()
                } else {
                    format!("{} kbps", cfg.ss_stereo_bitrate_kbps)
                };
                if ss.stream_active {
                    format!(
                        "{} · {} kbps live · Gain {:+} dB · W {}%",
                        if ss.true_stereo { "TRUE STEREO" } else { "STREAMING" },
                        ss.est_kbps,
                        cfg.ss_stereo_gain_db,
                        cfg.ss_stereo_width
                    )
                } else {
                    format!(
                        "{br} {} · Gain {:+} dB · W {}%",
                        if cfg.ss_stereo_celt { "CELT" } else { "Opus" },
                        cfg.ss_stereo_gain_db,
                        cfg.ss_stereo_width
                    )
                }
            }
            "better-screenshare" => {
                let bs = better_screenshare::stats_snapshot();
                let res = if cfg.bs_res_enabled {
                    format!("{}x{}", cfg.bs_width, cfg.bs_height)
                } else {
                    "Native res".into()
                };
                let fps = if cfg.bs_fps_enabled {
                    format!("{} fps", cfg.bs_fps)
                } else {
                    "Native fps".into()
                };
                let vbr = if cfg.bs_vbitrate_enabled {
                    format!("{}k", cfg.bs_vbitrate_kbps)
                } else {
                    "Auto br".into()
                };
                let hook_lbl = if bs.native_hooks > 0 {
                    format!("{}/7 live hooks", bs.native_hooks)
                } else if bs.hook_active {
                    "CBOR hook".into()
                } else {
                    "Waiting MediaCore".into()
                };
                format!(
                    "{hook_lbl} · {res} @ {fps} · {vbr} · {} · {} patched",
                    cfg.bs_codec.label(),
                    bs.patched_frames
                )
            }
            _ => String::new(),
        };

        let mut pcard = Div::new()
            .flex_col()
            .w_full()
            .rounded(12.0)
            .bg(p.surface)
            .border(1.0)
            .border_color(if is_expanded { p.accent_border } else { p.border });

        let title_row = Div::new()
            .flex_row()
            .items_center()
            .flex_wrap()
            .gap(8.0)
            .child_div(
                Div::new()
                    .w_px(8.0)
                    .h_px(8.0)
                    .rounded(9999.0)
                    .bg(if enabled { p.emerald } else { p.text_muted })
                    .shrink_0(),
            )
            .child_div(txt(plg.title, p.text, 15.0, 20.0))
            .child_div(micro_chip(plg.version, p.text_secondary, p.bg, p.border))
            .child_div(micro_chip(plg.category, p.accent, p.accent_soft, p.accent_border))
            .child_div(txt(&format!("by {}", plg.author), p.text_muted, 11.5, 16.0));

        let left_info = Div::new()
            .flex_col()
            .gap(6.0)
            .flex_1()
            .min_w_0()
            .child_div(title_row)
            .child_div(txt(plg.description, p.text_secondary, 12.5, 17.5))
            .child_div(txt(&live_meta, p.text_muted, 11.5, 15.0));

        const CFG_IDS: [&str; 16] = [
            "lc-plg-cfg-0",
            "lc-plg-cfg-1",
            "lc-plg-cfg-2",
            "lc-plg-cfg-3",
            "lc-plg-cfg-4",
            "lc-plg-cfg-5",
            "lc-plg-cfg-6",
            "lc-plg-cfg-7",
            "lc-plg-cfg-8",
            "lc-plg-cfg-9",
            "lc-plg-cfg-10",
            "lc-plg-cfg-11",
            "lc-plg-cfg-12",
            "lc-plg-cfg-13",
            "lc-plg-cfg-14",
            "lc-plg-cfg-15",
        ];
        const TOG_IDS: [&str; 16] = [
            "lc-plg-tog-0",
            "lc-plg-tog-1",
            "lc-plg-tog-2",
            "lc-plg-tog-3",
            "lc-plg-tog-4",
            "lc-plg-tog-5",
            "lc-plg-tog-6",
            "lc-plg-tog-7",
            "lc-plg-tog-8",
            "lc-plg-tog-9",
            "lc-plg-tog-10",
            "lc-plg-tog-11",
            "lc-plg-tog-12",
            "lc-plg-tog-13",
            "lc-plg-tog-14",
            "lc-plg-tog-15",
        ];
        let btn_cfg_id = CFG_IDS.get(idx).copied().unwrap_or("lc-plg-cfg-0");
        let btn_tog_id = TOG_IDS.get(idx).copied().unwrap_or("lc-plg-tog-0");

        let actions = Div::new()
            .flex_row()
            .items_center()
            .gap(8.0)
            .shrink_0()
            .child_button(ManaButton::new(
                btn_cfg_id,
                if is_expanded { "Close" } else { "Settings" },
                if is_expanded {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                },
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_TOGGLE_PLUGIN_SETTINGS,
                    arg: idx as u32,
                }),
            ))
            .child_button(ManaButton::new(
                btn_tog_id,
                if enabled { "Enabled" } else { "Disabled" },
                if enabled {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::CriticalSecondary
                },
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_TOGGLE_PLUGIN,
                    arg: idx as u32,
                }),
            ));

        let top_row = Div::new()
            .flex_row()
            .items_start()
            .justify_between()
            .gap(14.0)
            .w_full()
            .p(16.0)
            .child_div(left_info)
            .child_div(actions);

        pcard = pcard.child_div(top_row);

        if is_expanded {
            let drawer = match plg.id {
                "phoenix-stereo" => build_stereo_settings_drawer(p, cfg),
                "silent-typing" => build_silent_typing_settings_drawer(p, cfg),
                "no-telemetry" => build_no_telemetry_settings_drawer(p, cfg),
                "platform-spoofer" => build_platform_spoofer_settings_drawer(p, cfg),
                "fake-mute-deafen" => build_fake_voice_settings_drawer(p, cfg),
                "silent-call" => build_silent_call_settings_drawer(p, cfg),
                "follow-user" => build_follow_user_settings_drawer(p, cfg),
                "proxy" => build_proxy_settings_drawer(p, cfg),
                "custom-dns" => build_custom_dns_settings_drawer(p, cfg),
                "stereo-screenshare" => build_stereo_screenshare_settings_drawer(p, cfg),
                "better-screenshare" => build_better_screenshare_settings_drawer(p, cfg),
                _ => build_msglog_settings_drawer(
                    p,
                    cfg,
                    msglog_show_history,
                    msglog_history_filter,
                    msglog_history_hide_bots,
                    msglog_history_search,
                    search_target == SearchTarget::History,
                    msglog_history_page,
                ),
            };
            pcard = pcard.child_div(drawer);
        }

        page = page.child_div(pcard);
    }

    if shown == 0 {
        page = page.child_div(
            item_card(p, 20.0)
                .items_center()
                .gap(4.0)
                .child_div(txt("No plugins match your search", p.text, 14.0, 18.0))
                .child_div(txt(
                    "Clear your query or switch filter to All.",
                    p.text_secondary,
                    12.5,
                    16.5,
                )),
        );
    }

    // External Native DLL Plugins (`plugins/*.dll` via leetcord-sdk ABI v1)
    page = page.child_div(divider(p));
    page = page.child_div(build_external_plugins_section(p, cfg));

    page
}

unsafe fn build_external_plugins_section(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    let loaded = ext_loader::list_loaded();
    let ok_count = ext_loader::loaded_count();
    let dir_str = ext_loader::plugins_dir().display().to_string();

    let mut sec = Div::new().flex_col().w_full().gap(10.0);
    sec = sec.child_div(section_title(
        p,
        &format!("External DLL Plugins ({ok_count} loaded)"),
        Some(&format!(
            "Drop ABI v1 native Rust .dll plugins into {dir_str} and click Reload (hot-reload via shadow-copy)."
        )),
    ));

    let ctrl_row = Div::new()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child_button(ManaButton::new(
            "lc-ext-tog",
            if cfg.external_plugins_enabled { "Loader: ON" } else { "Loader: OFF" },
            if cfg.external_plugins_enabled {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_EXT_TOGGLE_LOADER, arg: 0 }),
        ))
        .child_button(ManaButton::new(
            "lc-ext-rel",
            "Reload External Plugins",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_EXT_RELOAD_ALL, arg: 0 }),
        ))
        .child_button(ManaButton::new(
            "lc-ext-dir",
            "Open plugins/ Folder",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_EXT_OPEN_FOLDER, arg: 0 }),
        ));
    sec = sec.child_div(ctrl_row);

    const UNLOAD_IDS: [&str; 8] = [
        "lc-ext-un-0",
        "lc-ext-un-1",
        "lc-ext-un-2",
        "lc-ext-un-3",
        "lc-ext-un-4",
        "lc-ext-un-5",
        "lc-ext-un-6",
        "lc-ext-un-7",
    ];
    if loaded.is_empty() {
        sec = sec.child_div(
            item_card(p, 12.0).child_div(txt(
                "No external .dll plugins found in plugins/. Build a cdylib using leetcord-sdk (ABI v1) to add your own.",
                p.text_muted,
                12.0,
                16.5,
            )),
        );
    } else {
        for (i, ep) in loaded.iter().take(UNLOAD_IDS.len()).enumerate() {
            let desc = if let Some(ref err) = ep.error {
                format!("{} · Error: {err}", ep.filename)
            } else {
                format!("{} · v{} by {} ({})", ep.description, ep.version, ep.author, ep.filename)
            };
            sec = sec.child_div(open_setting_row(
                p,
                Some(if ep.loaded { p.emerald } else { p.rose }),
                &ep.name,
                &desc,
                Some(if ep.loaded {
                    ("LOADED", p.emerald, p.emerald_soft, p.emerald_border)
                } else {
                    ("ERROR", p.rose, p.rose_soft, p.rose_border)
                }),
                if ep.loaded {
                    Some(ManaButton::new(
                        UNLOAD_IDS[i],
                        "Unload",
                        ButtonVariant::CriticalSecondary,
                        ButtonSize::Sm,
                        Some(ClickAction { kind: ACT_EXT_UNLOAD_IDX, arg: i as u32 }),
                    ))
                } else {
                    None
                },
            ));
        }
    }

    sec
}

unsafe fn build_stereo_settings_drawer(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    let st = stereo::status_snapshot();
    let mut panel = Div::new()
        .flex_col()
        .w_full()
        .gap(14.0)
        .p(16.0)
        .border_t(1.0)
        .border_color(p.border);

    if st.legacy_conflict {
        let warn = Div::new()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(10.0)
            .w_full()
            .px(10.0)
            .py(8.0)
            .rounded(6.0)
            .bg(p.surface)
            .border(1.0)
            .border_color(p.amber_border)
            .child_div(
                Div::new()
                    .flex_col()
                    .gap(2.0)
                    .child_div(txt("Standalone PhoenixStereo DLL Detected", p.amber, 12.5, 17.0))
                    .child_div(txt(
                        "phoenix_stereo_hook.dll is already loaded in this Discord process, so Leetcord skipped duplicate audio hooks. Uninstall standalone PhoenixStereo and restart Discord to control stereo here.",
                        p.text_muted,
                        11.5,
                        15.0,
                    )),
            )
            .child_div(micro_chip("CONFLICT", p.amber, p.amber_soft, p.amber_border));
        panel = panel.child_div(warn);
    }

    // Voice Call Bitrate Section (live mid-call)
    let br_title = if cfg.stereo_bitrate_kbps == 0 {
        format!("Voice Bitrate · Auto (Discord {} kbps)", st.discord_bitrate_kbps)
    } else {
        format!(
            "Voice Bitrate · {} kbps Opus (~{} kbps wire)",
            cfg.stereo_bitrate_kbps,
            cfg.stereo_bitrate_kbps + 25
        )
    };
    let br_sub = if st.in_call && st.frame_bytes > 0 {
        format!(
            "Live frame: {} B (~{} kbps Opus) · 320 kbps recommended to avoid MTU/jitter dropouts",
            st.frame_bytes,
            (st.frame_bytes * 50 * 8) / 1000
        )
    } else {
        "Applied live mid-call. Auto follows Discord's channel slider; 320k avoids 510k MTU/jitter dropouts.".to_string()
    };
    panel = panel.child_div(section_title(p, &br_title, Some(&br_sub)));

    let mut br_row = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    for &(kbps, lbl, id) in &[
        (0u32, "Auto (Discord)", "lc-st-br0"),
        (64, "64k", "lc-st-br1"),
        (96, "96k", "lc-st-br2"),
        (128, "128k", "lc-st-br3"),
        (192, "192k", "lc-st-br4"),
        (256, "256k", "lc-st-br5"),
        (320, "320k", "lc-st-br6"),
        (384, "384k", "lc-st-br7"),
        (510, "510k", "lc-st-br8"),
    ] {
        br_row = br_row.child_button(ManaButton::new(
            id,
            lbl,
            if cfg.stereo_bitrate_kbps == kbps {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_STEREO_SET_BITRATE,
                arg: kbps,
            }),
        ));
    }
    br_row = br_row
        .child_button(ManaButton::new(
            "lc-st-brm32",
            "-32k",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_STEREO_BITRATE_DELTA,
                arg: (-32i32) as u32,
            }),
        ))
        .child_button(ManaButton::new(
            "lc-st-brp32",
            "+32k",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_STEREO_BITRATE_DELTA,
                arg: 32,
            }),
        ));
    panel = panel.child_div(br_row).child_div(divider(p));

    // Input Gain Section
    let gain_title = format!(
        "Mic Gain · {:+} dB{}",
        cfg.stereo_gain_db,
        if st.clipping { " · Limiting" } else { "" }
    );
    panel = panel
        .child_div(section_title(p, &gain_title, None))
        .child_div(
            Div::new()
                .flex_row()
                .flex_wrap()
                .gap(6.0)
                .child_button(ManaButton::new(
                    "lc-st-gm3",
                    "-3 dB",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_STEREO_GAIN_DELTA, arg: (-3i32) as u32 }),
                ))
                .child_button(ManaButton::new(
                    "lc-st-gm1",
                    "-1 dB",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_STEREO_GAIN_DELTA, arg: (-1i32) as u32 }),
                ))
                .child_button(ManaButton::new(
                    "lc-st-g0",
                    "Reset (0 dB)",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_STEREO_GAIN_RESET, arg: 0 }),
                ))
                .child_button(ManaButton::new(
                    "lc-st-gp1",
                    "+1 dB",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_STEREO_GAIN_DELTA, arg: 1 }),
                ))
                .child_button(ManaButton::new(
                    "lc-st-gp3",
                    "+3 dB",
                    ButtonVariant::Primary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_STEREO_GAIN_DELTA, arg: 3 }),
                )),
        )
        .child_div(divider(p))
        .child_div(section_title(p, "Opus Options", None));

    let opts: [(&'static str, &str, &str, bool, u32); 6] = [
        (
            "lc-st-cbr",
            "Constant Bitrate (CBR)",
            "Lock packet size. When OFF, uses Constrained VBR for stable jitter.",
            cfg.stereo_cbr,
            0,
        ),
        ("lc-st-celt", "Force CELT Mode", "", cfg.stereo_celt, 1),
        ("lc-st-mus", "Music Mode", "", cfg.stereo_music, 2),
        ("lc-st-fb", "Fullband (20 kHz)", "", cfg.stereo_fullband, 3),
        ("lc-st-dtx", "Disable DTX", "Keep sending audio during silence.", cfg.stereo_disable_dtx, 4),
        ("lc-st-apm", "APM Stereo Guard", "Prevent downmixing mic to mono.", cfg.stereo_apm_guard, 5),
    ];

    for (id, title, desc, on, arg) in opts {
        panel = panel.child_div(open_toggle_row(
            p,
            title,
            desc,
            on,
            id,
            ClickAction {
                kind: ACT_STEREO_TOGGLE_OPT,
                arg,
            },
        ));
    }

    // Self-Mic Test (True Stereo Loopback) & Stereo Voice Messages (Ogg/Opus)
    panel = panel
        .child_div(divider(p))
        .child_div(section_title(
            p,
            "Self-Mic Test & Voice Messages",
            Some(&format!(
                "Stereo Mic Test: {} frames · Stereo Voice Messages: {} frames",
                st.stereo_mic_test_frames,
                st.stereo_voicemsg_frames,
            )),
        ))
        .child_div(open_toggle_row(
            p,
            "Stereo Mic Test (Loopback)",
            "Play back true 48 kHz 2ch stereo (with live DSP) during Discord Mic Test.",
            cfg.stereo_mic_test,
            "lc-st-mictest",
            ClickAction {
                kind: ACT_STEREO_TOGGLE_OPT,
                arg: 6,
            },
        ))
        .child_div(open_toggle_row(
            p,
            "Stereo Voice Messages",
            "Record Voice Messages in 2ch stereo Ogg/Opus instead of 32 kbps mono.",
            cfg.stereo_voice_messages,
            "lc-st-vmsg",
            ClickAction {
                kind: ACT_STEREO_TOGGLE_OPT,
                arg: 7,
            },
        ));

    let mut vm_row = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    vm_row = vm_row.child_div(txt("Voice Msg Bitrate:", p.text_secondary, 12.0, 16.0));
    for (i, &(kbps, lbl, id)) in [
        (64u32, "64 kbps", "lc-st-vm0"),
        (128, "128 kbps", "lc-st-vm1"),
        (256, "256 kbps", "lc-st-vm2"),
        (384, "384 kbps", "lc-st-vm3"),
        (510, "510 kbps", "lc-st-vm4"),
    ]
    .iter()
    .enumerate()
    {
        vm_row = vm_row.child_button(ManaButton::new(
            id,
            lbl,
            if cfg.stereo_voice_message_bitrate_kbps == kbps {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_STEREO_VM_BITRATE,
                arg: i as u32,
            }),
        ));
    }
    panel = panel.child_div(vm_row);

    // Phoenix Stereo DSP Suite Controls
    panel = panel
        .child_div(divider(p))
        .child_div(section_title(
            p,
            "DSP Profiles & Stereo Imaging",
            Some(&format!(
                "Width {}% · Haas {}ms · EQ {}/{}/{} dB · Gate {} · Mic Test fix: {} frames",
                cfg.stereo_width,
                cfg.stereo_haas_ms,
                cfg.stereo_eq_bass_db,
                cfg.stereo_eq_mid_db,
                cfg.stereo_eq_treble_db,
                if cfg.stereo_gate_db <= config::GATE_OFF_DB {
                    "OFF".to_string()
                } else {
                    format!("{} dB", cfg.stereo_gate_db)
                },
                st.tap_downmixed,
            )),
        ))
        .child_div(
            Div::new()
                .flex_row()
                .flex_wrap()
                .gap(6.0)
                .child_button(ManaButton::new(
                    "lc-st-pr0",
                    "Profile: Clean",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_STEREO_PROFILE, arg: 0 }),
                ))
                .child_button(ManaButton::new(
                    "lc-st-pr1",
                    "Profile: Vocal",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_STEREO_PROFILE, arg: 1 }),
                ))
                .child_button(ManaButton::new(
                    "lc-st-pr2",
                    "Profile: Music",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_STEREO_PROFILE, arg: 2 }),
                ))
                .child_button(ManaButton::new(
                    "lc-st-pr3",
                    "Profile: Boost",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_STEREO_PROFILE, arg: 3 }),
                )),
        );

    let mut w_row = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    w_row = w_row.child_div(txt("Width:", p.text_secondary, 12.0, 16.0));
    for (i, &(w, lbl, id)) in [
        (0u16, "0% Mono", "lc-st-w0"),
        (100, "100%", "lc-st-w1"),
        (150, "150%", "lc-st-w2"),
        (200, "200%", "lc-st-w3"),
    ]
    .iter()
    .enumerate()
    {
        w_row = w_row.child_button(ManaButton::new(
            id,
            lbl,
            if cfg.stereo_width == w { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_STEREO_WIDTH, arg: i as u32 }),
        ));
    }
    panel = panel.child_div(w_row);

    let mut h_row = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    h_row = h_row.child_div(txt("Haas:", p.text_secondary, 12.0, 16.0));
    for (i, &(ms, lbl, id)) in [
        (0u8, "OFF", "lc-st-h0"),
        (5, "5 ms", "lc-st-h1"),
        (10, "10 ms", "lc-st-h2"),
        (15, "15 ms", "lc-st-h3"),
    ]
    .iter()
    .enumerate()
    {
        h_row = h_row.child_button(ManaButton::new(
            id,
            lbl,
            if cfg.stereo_haas_ms == ms { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_STEREO_HAAS, arg: i as u32 }),
        ));
    }
    panel = panel.child_div(h_row);

    let mut g_row = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    g_row = g_row.child_div(txt("Gate:", p.text_secondary, 12.0, 16.0));
    for (i, &(db, lbl, id)) in [
        (config::GATE_OFF_DB, "OFF", "lc-st-ng0"),
        (-45, "-45 dB", "lc-st-ng1"),
        (-35, "-35 dB", "lc-st-ng2"),
        (-25, "-25 dB", "lc-st-ng3"),
    ]
    .iter()
    .enumerate()
    {
        g_row = g_row.child_button(ManaButton::new(
            id,
            lbl,
            if cfg.stereo_gate_db == db { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_STEREO_GATE, arg: i as u32 }),
        ));
    }
    panel = panel.child_div(g_row);

    for (id, title, desc, on, arg) in [
        ("lc-st-hpf", "80 Hz High-Pass Filter", "Removes desk rumble and low-end mic boom.", cfg.stereo_hpf, 0u32),
        ("lc-st-cmp", "3:1 Voice Compressor", "Evens out loud/quiet speech with +3 dB makeup.", cfg.stereo_compressor, 1),
        ("lc-st-swp", "Swap L / R Channels", "Reverses left and right stereo microphone channels.", cfg.stereo_swap_lr, 2),
        ("lc-st-hcl", "Hard Clip Overdrive", "Replace smooth soft limiter with hard 0 dBFS clip.", cfg.stereo_hard_clip, 3),
    ] {
        panel = panel.child_div(open_toggle_row(
            p,
            title,
            desc,
            on,
            id,
            ClickAction { kind: ACT_STEREO_DSP_TOGGLE, arg },
        ));
    }

    panel
}

fn truncate_preview(s: &str, max_chars: usize) -> String {
    let cleaned = s.replace('\r', "").replace('\n', " ↵ ");
    let mut iter = cleaned.chars();
    let head: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn build_msglog_settings_drawer(
    p: &ThemePalette,
    cfg: &LeetcordConfig,
    show_history: bool,
    history_filter: u32,
    hide_bots: bool,
    history_search: &str,
    history_search_focused: bool,
    history_page: usize,
) -> Div {
    let ml = msglog::stats_snapshot();
    let mut panel = Div::new()
        .flex_col()
        .w_full()
        .gap(14.0)
        .p(16.0)
        .border_t(1.0)
        .border_color(p.border);

    // Delete Behavior
    panel = panel
        .child_div(section_title(p, "Deleted Messages", None))
        .child_div(open_setting_row(
            p,
            None,
            "Delete Style",
            "",
            Some((cfg.msglog_delete_style.label(), p.rose, p.rose_soft, p.rose_border)),
            Some(ManaButton::new(
                "lc-ml-style",
                "Switch",
                ButtonVariant::Secondary,
                ButtonSize::Sm,
                Some(ClickAction { kind: ACT_MSGLOG_TOGGLE_OPT, arg: 0 }),
            )),
        ))
        .child_div(open_toggle_row(
            p,
            "Log Deleted Messages",
            "",
            cfg.msglog_log_deletes,
            "lc-ml-del",
            ClickAction { kind: ACT_MSGLOG_TOGGLE_OPT, arg: 1 },
        ))
        .child_div(open_toggle_row(
            p,
            "Collapse Deleted Messages",
            "Hide deleted text behind a one-line notice.",
            cfg.msglog_collapse_deleted,
            "lc-ml-col",
            ClickAction { kind: ACT_MSGLOG_TOGGLE_OPT, arg: 2 },
        ))
        .child_div(open_toggle_row(
            p,
            "Log Deleted Attachments",
            "",
            cfg.msglog_log_deleted_attachments,
            "lc-ml-att",
            ClickAction { kind: ACT_MSGLOG_TOGGLE_OPT, arg: 3 },
        ))
        .child_div(divider(p))
        .child_div(section_title(p, "Edited Messages", None))
        .child_div(open_toggle_row(
            p,
            "Log Message Edits",
            "",
            cfg.msglog_log_edits,
            "lc-ml-edt",
            ClickAction { kind: ACT_MSGLOG_TOGGLE_OPT, arg: 4 },
        ))
        .child_div(open_toggle_row(
            p,
            "Show Inline Edit History",
            "",
            cfg.msglog_inline_edits,
            "lc-ml-inl",
            ClickAction { kind: ACT_MSGLOG_TOGGLE_OPT, arg: 5 },
        ))
        .child_div(open_toggle_row(
            p,
            "Edit Diffs",
            "Highlight changed words.",
            cfg.msglog_show_edit_diffs,
            "lc-ml-dif",
            ClickAction { kind: ACT_MSGLOG_TOGGLE_OPT, arg: 6 },
        ))
        .child_div(open_toggle_row(
            p,
            "Separated Diff View",
            "Don't repeat the current message.",
            cfg.msglog_separated_diffs,
            "lc-ml-sep",
            ClickAction { kind: ACT_MSGLOG_TOGGLE_OPT, arg: 7 },
        ))
        .child_div(divider(p))
        .child_div(section_title(p, "Filters", None))
        .child_div(open_toggle_row(
            p,
            "Ignore Bots",
            "",
            cfg.msglog_ignore_bots,
            "lc-ml-bot",
            ClickAction { kind: ACT_MSGLOG_TOGGLE_OPT, arg: 8 },
        ))
        .child_div(open_toggle_row(
            p,
            "Ignore Own Messages",
            "",
            cfg.msglog_ignore_self,
            "lc-ml-slf",
            ClickAction { kind: ACT_MSGLOG_TOGGLE_OPT, arg: 9 },
        ))
        .child_div(open_toggle_row(
            p,
            "Ignore Own Edits",
            "",
            cfg.msglog_ignore_self_edits,
            "lc-ml-sle",
            ClickAction { kind: ACT_MSGLOG_TOGGLE_OPT, arg: 10 },
        ))
        .child_div(divider(p));

    // History Viewer Bar
    let hist_bar = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(8.0)
        .w_full()
        .child_div(txt(
            &format!(
                "Saved History · {} entries ({} deleted · {} edits · {} attachments)",
                ml.persisted_count, ml.deleted_count, ml.edited_count, ml.deleted_att_count
            ),
            p.text_secondary,
            12.0,
            16.0,
        ))
        .child_div(
            Div::new()
                .flex_row()
                .flex_wrap()
                .gap(6.0)
                .child_button(ManaButton::new(
                    "lc-ml-hv",
                    if show_history { "Hide History" } else { "History Viewer" },
                    if show_history { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_MSGLOG_TOGGLE_HISTORY, arg: 0 }),
                ))
                .child_button(ManaButton::new(
                    "lc-ml-rst",
                    "Restore Logs",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_MSGLOG_RESTORE, arg: 0 }),
                ))
                .child_button(ManaButton::new(
                    "lc-ml-exp",
                    "Export .txt",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_MSGLOG_EXPORT_TXT, arg: 0 }),
                ))
                .child_button(ManaButton::new(
                    "lc-ml-clr",
                    "Clear All",
                    ButtonVariant::CriticalSecondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_MSGLOG_CLEAR_ALL, arg: 0 }),
                )),
        );
    panel = panel.child_div(hist_bar);

    if show_history {
        const PAGE_SIZE: usize = 8;
        let qpage = msglog::query_logged_messages(
            msglog::HistoryFilter::from_u32(history_filter),
            hide_bots,
            history_search,
            history_page,
            PAGE_SIZE,
        );
        // Save the exact rendered page so Copy / Remove ALWAYS act on the exact clicked card!
        if let Ok(mut s) = state_lock().lock() {
            s.msglog_history_page = qpage.page;
            s.msglog_visible_items = qpage.items.clone();
        }

        let mut hv = Div::new()
            .flex_col()
            .w_full()
            .gap(10.0)
            .p(12.0)
            .rounded(10.0)
            .bg(p.bg)
            .border(1.0)
            .border_color(p.border);

        // Live History Search Bar (author, content, edit history, channel ID)
        let hs_display = if history_search.is_empty() {
            if history_search_focused {
                "Type author, text, or channel ID... |".to_string()
            } else {
                "Filter logs by author, message text, or channel ID...".to_string()
            }
        } else if history_search_focused {
            format!("{history_search}|")
        } else {
            history_search.to_string()
        };
        let mut hs_btns = Div::new().flex_row().items_center().gap(6.0).shrink_0();
        if !history_search.is_empty() {
            hs_btns = hs_btns.child_button(ManaButton::new(
                "lc-hv-sclr",
                "Clear",
                ButtonVariant::Secondary,
                ButtonSize::Sm,
                Some(ClickAction { kind: ACT_MSGLOG_HISTORY_SEARCH_CLEAR, arg: 0 }),
            ));
        }
        hs_btns = hs_btns.child_button(ManaButton::new(
            "lc-hv-sfoc",
            if history_search_focused { "Done" } else { "Search" },
            if history_search_focused { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_MSGLOG_HISTORY_SEARCH_FOCUS, arg: 0 }),
        ));
        let hs_bar = Div::new()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(8.0)
            .w_full()
            .px(10.0)
            .py(6.0)
            .rounded(8.0)
            .bg(p.surface)
            .border(if history_search_focused { 1.5 } else { 1.0 })
            .border_color(if history_search_focused { p.accent } else { p.border })
            .child_div(
                Div::new().flex_1().min_w_0().child_div(txt(
                    &hs_display,
                    if history_search.is_empty() && !history_search_focused {
                        p.text_muted
                    } else {
                        p.text
                    },
                    12.0,
                    16.0,
                )),
            )
            .child_div(hs_btns);
        hv = hv.child_div(hs_bar);

        // Filter pills with LIVE counts + Hide Bots toggle
        let fbar = Div::new()
            .flex_row()
            .items_center()
            .flex_wrap()
            .gap(6.0)
            .child_button(ManaButton::new(
                "lc-hv-0",
                &format!("All ({})", qpage.all_count),
                if history_filter == 0 { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                ButtonSize::Sm,
                Some(ClickAction { kind: ACT_MSGLOG_HISTORY_FILTER, arg: 0 }),
            ))
            .child_button(ManaButton::new(
                "lc-hv-1",
                &format!("Deleted ({})", qpage.deleted_count),
                if history_filter == 1 { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                ButtonSize::Sm,
                Some(ClickAction { kind: ACT_MSGLOG_HISTORY_FILTER, arg: 1 }),
            ))
            .child_button(ManaButton::new(
                "lc-hv-2",
                &format!("Edited ({})", qpage.edited_count),
                if history_filter == 2 { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                ButtonSize::Sm,
                Some(ClickAction { kind: ACT_MSGLOG_HISTORY_FILTER, arg: 2 }),
            ))
            .child_button(ManaButton::new(
                "lc-hv-3",
                &format!("Attachments ({})", qpage.att_count),
                if history_filter == 3 { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                ButtonSize::Sm,
                Some(ClickAction { kind: ACT_MSGLOG_HISTORY_FILTER, arg: 3 }),
            ))
            .child_button(ManaButton::new(
                "lc-hv-bots",
                if hide_bots { "Bots: Hidden" } else { "Hide Bots" },
                if hide_bots { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                ButtonSize::Sm,
                Some(ClickAction { kind: ACT_MSGLOG_HISTORY_HIDE_BOTS, arg: 0 }),
            ));
        hv = hv.child_div(fbar);

        if qpage.items.is_empty() {
            hv = hv.child_div(txt(
                "No logged messages match the current filter.",
                p.text_muted,
                12.0,
                16.0,
            ));
        } else {
            const CPY_IDS: [&str; 8] = [
                "lc-hc-0", "lc-hc-1", "lc-hc-2", "lc-hc-3", "lc-hc-4", "lc-hc-5", "lc-hc-6", "lc-hc-7",
            ];
            const REM_IDS: [&str; 8] = [
                "lc-hr-0", "lc-hr-1", "lc-hr-2", "lc-hr-3", "lc-hr-4", "lc-hr-5", "lc-hr-6", "lc-hr-7",
            ];
            for (idx, item) in qpage.items.iter().take(PAGE_SIZE).enumerate() {
                let who = if item.author.is_empty() { "unknown" } else { &item.author };
                let mut entry = Div::new()
                    .flex_col()
                    .w_full()
                    .gap(4.0)
                    .p(10.0)
                    .rounded(8.0)
                    .bg(p.surface)
                    .border(1.0)
                    .border_color(p.border);

                let (badge_lbl, b_fg, b_bg, b_bd) = match (item.deleted, !item.edit_history.is_empty()) {
                    (true, true) => ("DEL + EDITED", p.rose, p.rose_soft, p.rose_border),
                    (true, false) => ("DELETED", p.rose, p.rose_soft, p.rose_border),
                    (false, true) => ("EDITED", p.accent, p.accent_soft, p.accent_border),
                    (false, false) => ("ATTACHMENT", p.amber, p.amber_soft, p.amber_border),
                };

                let mut hdr_left = Div::new()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap(6.0)
                    .flex_1()
                    .min_w_0()
                    .child_div(txt(who, p.text, 12.5, 16.0))
                    .child_div(micro_chip(badge_lbl, b_fg, b_bg, b_bd));
                if item.is_bot {
                    hdr_left = hdr_left.child_div(micro_chip("BOT", p.blue, p.bg, p.border));
                }
                if !item.event_time_label.is_empty() {
                    hdr_left = hdr_left.child_div(txt(&item.event_time_label, p.text_muted, 11.0, 15.0));
                }
                if item.channel_id.len() >= 4 {
                    let tail = &item.channel_id[item.channel_id.len() - 4..];
                    hdr_left = hdr_left.child_div(txt(&format!("ch …{tail}"), p.text_muted, 11.0, 15.0));
                }

                let hdr_btns = Div::new()
                    .flex_row()
                    .items_center()
                    .gap(6.0)
                    .shrink_0()
                    .child_button(ManaButton::new(
                        CPY_IDS[idx],
                        "Copy",
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        Some(ClickAction { kind: ACT_MSGLOG_COPY_ENTRY, arg: idx as u32 }),
                    ))
                    .child_button(ManaButton::new(
                        REM_IDS[idx],
                        "Remove",
                        ButtonVariant::CriticalSecondary,
                        ButtonSize::Sm,
                        Some(ClickAction { kind: ACT_MSGLOG_REMOVE_ENTRY, arg: idx as u32 }),
                    ));

                let top = Div::new()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .child_div(hdr_left)
                    .child_div(hdr_btns);
                entry = entry.child_div(top);

                for (vi, v) in item.edit_history.iter().enumerate() {
                    let vt = if v.time_label.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", v.time_label)
                    };
                    entry = entry.child_div(txt(
                        &format!("v{}{vt}: {}", vi + 1, truncate_preview(&v.content, 220)),
                        p.text_muted,
                        11.5,
                        15.5,
                    ));
                }
                let body_preview = truncate_preview(&item.display_content, 240);
                let body_prefix = if item.edit_history.is_empty() { "" } else { "current: " };
                entry = entry.child_div(txt(
                    &format!("{body_prefix}{body_preview}"),
                    if item.deleted { p.rose } else { p.text_secondary },
                    12.0,
                    16.5,
                ));
                if !item.deleted_attachments.is_empty() {
                    entry = entry.child_div(txt(
                        &format!("deleted attachments: {}", item.deleted_attachments.join(", ")),
                        p.amber,
                        11.5,
                        15.0,
                    ));
                }
                hv = hv.child_div(entry);
            }

            // Pagination footer
            if qpage.total_pages > 1 {
                let mut pager_btns = Div::new().flex_row().items_center().gap(6.0);
                if qpage.page > 0 {
                    pager_btns = pager_btns.child_button(ManaButton::new(
                        "lc-hv-prev",
                        "← Prev",
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        Some(ClickAction { kind: ACT_MSGLOG_HISTORY_PAGE, arg: 0 }),
                    ));
                }
                if qpage.page + 1 < qpage.total_pages {
                    pager_btns = pager_btns.child_button(ManaButton::new(
                        "lc-hv-next",
                        "Next →",
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        Some(ClickAction { kind: ACT_MSGLOG_HISTORY_PAGE, arg: 1 }),
                    ));
                }
                let pager = Div::new()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .pt(4.0)
                    .child_div(txt(
                        &format!(
                            "Page {} / {} · {} matching entries (newest first)",
                            qpage.page + 1,
                            qpage.total_pages,
                            qpage.filtered_total
                        ),
                        p.text_muted,
                        11.5,
                        15.0,
                    ))
                    .child_div(pager_btns);
                hv = hv.child_div(pager);
            }
        }
        panel = panel.child_div(hv);
    }

    panel
}

unsafe fn build_silent_typing_settings_drawer(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    let st = silent_typing::stats_snapshot();
    let mut panel = Div::new()
        .flex_col()
        .w_full()
        .gap(14.0)
        .p(16.0)
        .border_t(1.0)
        .border_color(p.border);

    panel = panel
        .child_div(open_toggle_row(
            p,
            "Hide by Default",
            if cfg.silent_typing_default_hidden {
                "Hidden everywhere except listed channels."
            } else {
                "Shown everywhere except listed channels."
            },
            cfg.silent_typing_default_hidden,
            "lc-ty-def",
            ClickAction {
                kind: ACT_SILENT_TYPING_TOGGLE_OPT,
                arg: 0,
            },
        ))
        .child_div(open_toggle_row(
            p,
            "Hide Others' Typing Indicators",
            "",
            cfg.silent_typing_hide_others,
            "lc-ty-oth",
            ClickAction {
                kind: ACT_SILENT_TYPING_TOGGLE_OPT,
                arg: 1,
            },
        ))
        .child_div(divider(p));

    let list_title = if cfg.silent_typing_default_hidden {
        "Allowed Channels"
    } else {
        "Hidden Channels"
    };
    let ids: Vec<&str> = cfg
        .silent_typing_channels
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let list_desc = if ids.is_empty() {
        "None".to_string()
    } else {
        ids.join(", ")
    };

    let last_ch = st.last_channel_id;
    let last_in_list = last_ch != 0
        && config::id_in_csv(&cfg.silent_typing_channels, &last_ch.to_string());
    let mut btns = Div::new().flex_row().flex_wrap().gap(8.0);
    if last_ch != 0 {
        let ch_str = last_ch.to_string();
        let tail = if ch_str.len() >= 4 {
            &ch_str[ch_str.len() - 4..]
        } else {
            &ch_str
        };
        let lbl = if last_in_list {
            format!("Remove Last Channel (…{tail})")
        } else {
            format!("Add Last Channel (…{tail})")
        };
        btns = btns.child_button(ManaButton::new(
            "lc-ty-ch",
            &lbl,
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_SILENT_TYPING_TOGGLE_LAST_CH,
                arg: 0,
            }),
        ));
    }
    if !ids.is_empty() {
        btns = btns.child_button(ManaButton::new(
            "lc-ty-clr",
            "Clear List",
            ButtonVariant::CriticalSecondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_SILENT_TYPING_CLEAR_LIST,
                arg: 0,
            }),
        ));
    }

    panel = panel
        .child_div(section_title(p, list_title, Some(&list_desc)))
        .child_div(btns);

    panel
}

unsafe fn build_no_telemetry_settings_drawer(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    let nt = no_telemetry::stats_snapshot();
    Div::new()
        .flex_col()
        .w_full()
        .gap(14.0)
        .p(16.0)
        .border_t(1.0)
        .border_color(p.border)
        .child_div(open_toggle_row(
            p,
            "Block Analytics (/science)",
            "",
            cfg.no_telemetry_block_science,
            "lc-nt-sci",
            ClickAction {
                kind: ACT_NO_TELEMETRY_TOGGLE_OPT,
                arg: 0,
            },
        ))
        .child_div(open_toggle_row(
            p,
            "Block Metrics (/metrics/v2)",
            "",
            cfg.no_telemetry_block_metrics,
            "lc-nt-met",
            ClickAction {
                kind: ACT_NO_TELEMETRY_TOGGLE_OPT,
                arg: 1,
            },
        ))
        .child_div(open_toggle_row(
            p,
            "Block Sentry",
            "",
            cfg.no_telemetry_block_sentry,
            "lc-nt-sen",
            ClickAction {
                kind: ACT_NO_TELEMETRY_TOGGLE_OPT,
                arg: 2,
            },
        ))
        .child_div(divider(p))
        .child_div(txt(
            &format!(
                "Blocked this session · {} total ({} science · {} metrics · {} sentry)",
                nt.total_blocked(),
                nt.blocked_science,
                nt.blocked_metrics,
                nt.blocked_sentry
            ),
            p.text_secondary,
            12.0,
            16.0,
        ))
}

unsafe fn build_platform_spoofer_settings_drawer(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    const PLAT_IDS: [&str; 7] = [
        "lc-ps-0", "lc-ps-1", "lc-ps-2", "lc-ps-3", "lc-ps-4", "lc-ps-5", "lc-ps-6",
    ];
    let ps = platform_spoofer::stats_snapshot();
    let mut btns = Div::new().flex_row().flex_wrap().gap(6.0);
    for (idx, plat) in SpoofPlatform::ALL.iter().enumerate() {
        let active = *plat == cfg.platform_spoofer_target;
        btns = btns.child_button(ManaButton::new(
            PLAT_IDS[idx],
            plat.label(),
            if active {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_PLATFORM_SET,
                arg: idx as u32,
            }),
        ));
    }

    let status_line = if ps.pending_reidentify {
        format!(
            "Re-identifying live as {}...",
            cfg.platform_spoofer_target.label()
        )
    } else if let Some(live) = ps.last_live_platform {
        format!(
            "Live ({}) · {} IDENTIFYs · {} reconnects",
            live.label(),
            ps.identify_spoofed_count,
            ps.reidentify_count
        )
    } else if ps.instant_ready {
        "Pick any platform to switch live (no restart needed).".to_string()
    } else if ps.spoofed_count > 0 {
        format!(
            "Active ({}) · {} properties spoofed",
            cfg.platform_spoofer_target.label(),
            ps.spoofed_count
        )
    } else {
        "Restart Discord to apply platform change on this build.".to_string()
    };

    let action_btn = if ps.instant_ready {
        ManaButton::new(
            "lc-ps-reid",
            "Re-Identify Now",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_PLATFORM_REIDENTIFY,
                arg: 0,
            }),
        )
    } else {
        ManaButton::new(
            "lc-ps-rst",
            "Restart Discord",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_PLATFORM_RESTART,
                arg: 0,
            }),
        )
    };

    Div::new()
        .flex_col()
        .w_full()
        .gap(12.0)
        .p(16.0)
        .border_t(1.0)
        .border_color(p.border)
        .child_div(section_title(p, "Platform", None))
        .child_div(btns)
        .child_div(
            Div::new()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(8.0)
                .w_full()
                .child_div(txt(&status_line, p.text_secondary, 12.0, 16.0))
                .child_button(action_btn),
        )
}

unsafe fn build_fake_voice_settings_drawer(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    let fv = fake_mute_deafen::stats_snapshot();
    Div::new()
        .flex_col()
        .w_full()
        .gap(14.0)
        .p(16.0)
        .border_t(1.0)
        .border_color(p.border)
        .child_div(open_toggle_row(
            p,
            "Fake Mute",
            "",
            cfg.fake_voice_mute,
            "lc-fv-mute",
            ClickAction {
                kind: ACT_FAKE_VOICE_TOGGLE_OPT,
                arg: 0,
            },
        ))
        .child_div(open_toggle_row(
            p,
            "Fake Deafen",
            "",
            cfg.fake_voice_deafen,
            "lc-fv-deaf",
            ClickAction {
                kind: ACT_FAKE_VOICE_TOGGLE_OPT,
                arg: 1,
            },
        ))
        .child_div(open_toggle_row(
            p,
            "Keep Mic Live on Fake Deafen",
            "",
            cfg.fake_voice_auto_mute,
            "lc-fv-auto",
            ClickAction {
                kind: ACT_FAKE_VOICE_TOGGLE_OPT,
                arg: 2,
            },
        ))
        .child_div(open_toggle_row(
            p,
            "Fake Camera",
            "",
            cfg.fake_voice_video,
            "lc-fv-cam",
            ClickAction {
                kind: ACT_FAKE_VOICE_TOGGLE_OPT,
                arg: 3,
            },
        ))
        .child_div(divider(p))
        .child_div(txt(
            &format!(
                "Synced with Discord's Mute / Deafen buttons & Mic / Headphones menus · {}",
                if fv.native_sync_ready { "native audio sync active" } else { "gateway fallback" }
            ),
            p.text_secondary,
            12.0,
            16.0,
        ))
}

unsafe fn build_silent_call_settings_drawer(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    let sc = silent_call::stats_snapshot();
    Div::new()
        .flex_col()
        .w_full()
        .gap(14.0)
        .p(16.0)
        .border_t(1.0)
        .border_color(p.border)
        .child_div(open_toggle_row(
            p,
            "Silence Group Calls",
            "",
            cfg.silent_call_group,
            "lc-sc-grp",
            ClickAction {
                kind: ACT_SILENT_CALL_TOGGLE_OPT,
                arg: 0,
            },
        ))
        .child_div(open_toggle_row(
            p,
            "Silence DM Calls",
            "",
            cfg.silent_call_dm,
            "lc-sc-dm",
            ClickAction {
                kind: ACT_SILENT_CALL_TOGGLE_OPT,
                arg: 1,
            },
        ))
        .child_div(divider(p))
        .child_div(txt(
            &format!(
                "Silenced {} automatic call rings · Manual Ring to Call still works",
                sc.silenced_calls
            ),
            p.text_secondary,
            12.0,
            16.0,
        ))
}

unsafe fn build_follow_user_settings_drawer(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    const PICK_IDS: [&str; 5] = [
        "lc-fu-p0", "lc-fu-p1", "lc-fu-p2", "lc-fu-p3", "lc-fu-p4",
    ];
    let fu = follow_user::stats_snapshot();
    let recent = follow_user::recent_voice_users(5);
    if let Ok(mut s) = state_lock().lock() {
        s.follow_recent_users = recent.clone();
    }

    let target_label = if cfg.follow_user_target_id.is_empty() {
        "Target: None".to_string()
    } else if fu.target_channel_id != 0 {
        format!(
            "Target: {} (in VC {})",
            cfg.follow_user_target_id, fu.target_channel_id
        )
    } else {
        format!("Target: {}", cfg.follow_user_target_id)
    };

    let mut target_btns = Div::new()
        .flex_row()
        .flex_wrap()
        .gap(8.0)
        .child_button(ManaButton::new(
            "lc-fu-paste",
            "Paste User ID",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_FOLLOW_PASTE_ID,
                arg: 0,
            }),
        ));
    if !cfg.follow_user_target_id.is_empty() {
        target_btns = target_btns
            .child_button(ManaButton::new(
                "lc-fu-now",
                "Follow Now",
                ButtonVariant::Primary,
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_FOLLOW_NOW,
                    arg: 0,
                }),
            ))
            .child_button(ManaButton::new(
                "lc-fu-clr",
                "Unfollow",
                ButtonVariant::CriticalSecondary,
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_FOLLOW_UNFOLLOW,
                    arg: 0,
                }),
            ));
    }

    let mut panel = Div::new()
        .flex_col()
        .w_full()
        .gap(14.0)
        .p(16.0)
        .border_t(1.0)
        .border_color(p.border)
        .child_div(section_title(p, &target_label, None))
        .child_div(target_btns);

    if !recent.is_empty() {
        let mut pick_row = Div::new().flex_row().flex_wrap().gap(6.0);
        for (idx, u) in recent.iter().enumerate().take(5) {
            let is_cur = cfg.follow_user_target_id == u.user_id.to_string();
            pick_row = pick_row.child_button(ManaButton::new(
                PICK_IDS[idx],
                &u.display_name,
                if is_cur {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                },
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_FOLLOW_PICK_RECENT,
                    arg: idx as u32,
                }),
            ));
        }
        panel = panel
            .child_div(section_title(p, "Active Voice Users", None))
            .child_div(pick_row);
    }

    panel
        .child_div(divider(p))
        .child_div(open_toggle_row(
            p,
            "Follow on Select",
            "",
            cfg.follow_user_execute_on_follow,
            "lc-fu-exec",
            ClickAction {
                kind: ACT_FOLLOW_TOGGLE_OPT,
                arg: 0,
            },
        ))
        .child_div(open_toggle_row(
            p,
            "Manual Trigger Only",
            "",
            cfg.follow_user_only_manual,
            "lc-fu-man",
            ClickAction {
                kind: ACT_FOLLOW_TOGGLE_OPT,
                arg: 1,
            },
        ))
        .child_div(open_toggle_row(
            p,
            "Follow Leave",
            "",
            cfg.follow_user_follow_leave,
            "lc-fu-lv",
            ClickAction {
                kind: ACT_FOLLOW_TOGGLE_OPT,
                arg: 2,
            },
        ))
        .child_div(open_toggle_row(
            p,
            "Auto Move Back",
            "",
            cfg.follow_user_auto_move_back,
            "lc-fu-back",
            ClickAction {
                kind: ACT_FOLLOW_TOGGLE_OPT,
                arg: 3,
            },
        ))
        .child_div(divider(p))
        .child_div(txt(
            &format!(
                "Right-click any user -> Follow User · Jumps: {} · Client: {}",
                fu.follow_jumps,
                if fu.has_client { "ready" } else { "waiting" }
            ),
            p.text_secondary,
            12.0,
            16.0,
        ))
}

unsafe fn build_proxy_settings_drawer(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    let px = proxy::stats_snapshot();
    let test_st = proxy::test_state_snapshot();
    let cur_parsed = proxy::parse_proxy_url(&cfg.proxy_url).ok();
    let masked = proxy::mask_proxy_for_display(&cfg.proxy_url);

    let mut drawer = Div::new()
        .flex_col()
        .w_full()
        .gap(12.0)
        .p(16.0)
        .bg(p.bg)
        .border_t(1.0)
        .border_color(p.border);

    let addr_box = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(10.0)
        .w_full()
        .px(12.0)
        .py(10.0)
        .rounded(8.0)
        .bg(p.surface)
        .border(1.0)
        .border_color(if cfg.proxy_enabled && cur_parsed.is_some() {
            p.emerald_border
        } else {
            p.border
        })
        .child_div(
            Div::new()
                .flex_col()
                .gap(2.0)
                .flex_1()
                .min_w_0()
                .child_div(txt("Proxy Address", p.text_muted, 11.0, 14.0))
                .child_div(txt(
                    &masked,
                    if cur_parsed.is_some() { p.text } else { p.text_secondary },
                    13.0,
                    18.0,
                )),
        )
        .child_div(
            Div::new()
                .flex_row()
                .items_center()
                .gap(6.0)
                .shrink_0()
                .child_button(ManaButton::new(
                    "lc-px-paste",
                    "Paste Proxy",
                    ButtonVariant::Primary,
                    ButtonSize::Sm,
                    Some(ClickAction {
                        kind: ACT_PROXY_PASTE_URL,
                        arg: 0,
                    }),
                ))
                .child_button(ManaButton::new(
                    "lc-px-test",
                    if test_st.testing { "Testing..." } else { "Test" },
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction {
                        kind: ACT_PROXY_TEST,
                        arg: 0,
                    }),
                ))
                .child_button(ManaButton::new(
                    "lc-px-clear",
                    "Clear",
                    ButtonVariant::CriticalSecondary,
                    ButtonSize::Sm,
                    Some(ClickAction {
                        kind: ACT_PROXY_CLEAR_URL,
                        arg: 0,
                    }),
                )),
        );
    drawer = drawer.child_div(addr_box);

    // Quick protocol selector (switches prefix of the current proxy URL)
    const SCHEME_IDS: [&str; 4] = ["lc-px-http", "lc-px-https", "lc-px-s5", "lc-px-s4"];
    let mut scheme_row = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(10.0)
        .w_full()
        .child_div(txt("Protocol", p.text_secondary, 12.5, 17.0));
    let mut scheme_btns = Div::new().flex_row().items_center().gap(6.0).shrink_0();
    for (i, sch) in proxy::ProxyScheme::ALL.iter().enumerate() {
        let selected = cur_parsed.as_ref().is_some_and(|pr| pr.scheme == *sch);
        scheme_btns = scheme_btns.child_button(ManaButton::new(
            SCHEME_IDS[i],
            sch.label(),
            if selected {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_PROXY_SET_SCHEME,
                arg: i as u32,
            }),
        ));
    }
    scheme_row = scheme_row.child_div(scheme_btns);
    drawer = drawer.child_div(scheme_row);

    drawer = drawer.child_div(txt(
        "Formats: socks5://user:pass@host:1080 · http://host:8080 · host:port:user:pass",
        p.text_muted,
        11.5,
        15.0,
    ));

    drawer = drawer.child_div(divider(p));

    drawer = drawer.child_div(open_toggle_row(
        p,
        "Bypass Localhost",
        "Keep 127.0.0.1 and localhost direct for local RPC/IPC.",
        cfg.proxy_bypass_local,
        "lc-px-local",
        ClickAction {
            kind: ACT_PROXY_TOGGLE_BYPASS,
            arg: 0,
        },
    ));

    if !test_st.last_result.is_empty() {
        let col = match test_st.last_ok {
            Some(true) => p.emerald,
            Some(false) => p.rose,
            None => p.amber,
        };
        drawer = drawer.child_div(txt(
            &format!("Test: {}", test_st.last_result),
            col,
            12.0,
            16.0,
        ));
    }

    drawer = drawer.child_div(divider(p));

    let footer = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(10.0)
        .w_full()
        .child_div(txt(
            &format!(
                "Routed: {} · Local bypassed: {} · Fail-closed (no direct fallback)",
                px.proxied_count, px.bypassed_count
            ),
            p.text_secondary,
            12.0,
            16.0,
        ))
        .child_button(ManaButton::new(
            "lc-px-reconn",
            "Reconnect",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_PROXY_APPLY_RECONNECT,
                arg: 0,
            }),
        ));
    drawer.child_div(footer)
}

unsafe fn build_custom_dns_settings_drawer(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    let dns = custom_dns::stats_snapshot();
    let test_st = custom_dns::test_state_snapshot();
    let active_srvs = custom_dns::active_servers_summary(cfg);

    let mut drawer = Div::new()
        .flex_col()
        .w_full()
        .gap(12.0)
        .p(16.0)
        .bg(p.bg)
        .border_t(1.0)
        .border_color(p.border);

    // Provider preset buttons
    const PROV_IDS: [&str; 6] = [
        "lc-dns-sb",
        "lc-dns-q9",
        "lc-dns-mv",
        "lc-dns-cf",
        "lc-dns-gg",
        "lc-dns-cu",
    ];
    let mut prov_btns = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    for (i, prov) in DnsProvider::ALL.iter().enumerate() {
        let selected = cfg.custom_dns_provider == *prov;
        prov_btns = prov_btns.child_button(ManaButton::new(
            PROV_IDS[i],
            prov.label(),
            if selected {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_DNS_SET_PROVIDER,
                arg: i as u32,
            }),
        ));
    }
    drawer = drawer
        .child_div(txt("DNS Provider", p.text_secondary, 12.5, 17.0))
        .child_div(prov_btns);

    // Active resolvers & custom paste box
    let v4_disp = if cfg.custom_dns_provider == DnsProvider::Custom {
        let mut parts = Vec::new();
        if !cfg.custom_dns_v4_primary.is_empty() {
            parts.push(cfg.custom_dns_v4_primary.as_str());
        }
        if !cfg.custom_dns_v4_secondary.is_empty() {
            parts.push(cfg.custom_dns_v4_secondary.as_str());
        }
        if parts.is_empty() {
            "Not set (paste IPv4 like 1.1.1.1, 1.0.0.1)".to_string()
        } else {
            parts.join(", ")
        }
    } else {
        active_srvs.clone()
    };

    let mut srv_box = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(10.0)
        .w_full()
        .px(12.0)
        .py(10.0)
        .rounded(8.0)
        .bg(p.surface)
        .border(1.0)
        .border_color(if cfg.custom_dns_enabled {
            p.emerald_border
        } else {
            p.border
        })
        .child_div(
            Div::new()
                .flex_col()
                .gap(2.0)
                .flex_1()
                .min_w_0()
                .child_div(txt(
                    &format!("Active Resolvers ({})", cfg.custom_dns_provider.label()),
                    p.text_muted,
                    11.0,
                    14.0,
                ))
                .child_div(txt(&v4_disp, p.text, 13.0, 18.0)),
        );

    let mut srv_acts = Div::new().flex_row().items_center().gap(6.0).shrink_0();
    if cfg.custom_dns_provider == DnsProvider::Custom {
        srv_acts = srv_acts
            .child_button(ManaButton::new(
                "lc-dns-pv4",
                "Paste IPv4",
                ButtonVariant::Primary,
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_DNS_PASTE_V4,
                    arg: 0,
                }),
            ))
            .child_button(ManaButton::new(
                "lc-dns-pv6",
                "Paste IPv6",
                ButtonVariant::Secondary,
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_DNS_PASTE_V6,
                    arg: 0,
                }),
            ))
            .child_button(ManaButton::new(
                "lc-dns-clr",
                "Clear",
                ButtonVariant::CriticalSecondary,
                ButtonSize::Sm,
                Some(ClickAction {
                    kind: ACT_DNS_CLEAR_CUSTOM,
                    arg: 0,
                }),
            ));
    }
    srv_acts = srv_acts.child_button(ManaButton::new(
        "lc-dns-test",
        if test_st.testing { "Testing..." } else { "Test DNS" },
        ButtonVariant::Secondary,
        ButtonSize::Sm,
        Some(ClickAction {
            kind: ACT_DNS_TEST,
            arg: 0,
        }),
    ));
    srv_box = srv_box.child_div(srv_acts);
    drawer = drawer.child_div(srv_box);

    if cfg.custom_dns_provider == DnsProvider::Custom
        && (!cfg.custom_dns_v6_primary.is_empty() || !cfg.custom_dns_v6_secondary.is_empty())
    {
        drawer = drawer.child_div(txt(
            &format!(
                "Custom IPv6: {} {}",
                cfg.custom_dns_v6_primary, cfg.custom_dns_v6_secondary
            ),
            p.text_muted,
            11.5,
            15.0,
        ));
    }

    // Cache TTL presets
    const TTL_PRESETS: [(u32, &str, &str); 4] = [
        (5, "5m", "lc-dns-ttl-5"),
        (15, "15m", "lc-dns-ttl-15"),
        (30, "30m", "lc-dns-ttl-30"),
        (60, "60m", "lc-dns-ttl-60"),
    ];
    let mut ttl_btns = Div::new().flex_row().items_center().gap(6.0).shrink_0();
    for (mins, lbl, id) in TTL_PRESETS {
        ttl_btns = ttl_btns.child_button(ManaButton::new(
            id,
            lbl,
            if cfg.custom_dns_cache_minutes == mins {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_DNS_SET_TTL,
                arg: mins,
            }),
        ));
    }
    ttl_btns = ttl_btns.child_button(ManaButton::new(
        "lc-dns-cc",
        "Clear Cache",
        ButtonVariant::Secondary,
        ButtonSize::Sm,
        Some(ClickAction {
            kind: ACT_DNS_CLEAR_CACHE,
            arg: 0,
        }),
    ));
    drawer = drawer.child_div(
        Div::new()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(10.0)
            .w_full()
            .child_div(txt("Cache TTL Cap", p.text_secondary, 12.5, 17.0))
            .child_div(ttl_btns),
    );

    drawer = drawer.child_div(divider(p)).child_div(open_toggle_row(
        p,
        "Fallback to System DNS",
        "Use Windows DNS if custom resolver times out (disable for strict mode).",
        cfg.custom_dns_fallback_system,
        "lc-dns-fb",
        ClickAction {
            kind: ACT_DNS_TOGGLE_FALLBACK,
            arg: 0,
        },
    ));

    if !test_st.last_result.is_empty() {
        let col = match test_st.last_ok {
            Some(true) => p.emerald,
            Some(false) => p.rose,
            None => p.amber,
        };
        drawer = drawer.child_div(txt(
            &format!("Test: {}", test_st.last_result),
            col,
            12.0,
            16.0,
        ));
    }

    drawer = drawer.child_div(divider(p));
    let footer = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(10.0)
        .w_full()
        .child_div(txt(
            &format!(
                "Resolved: {} · Cache hits: {} ({} entries) · Fallbacks: {} · Failed: {}",
                dns.resolved_count,
                dns.cache_hit_count,
                dns.cache_entries,
                dns.fallback_count,
                dns.failed_count
            ),
            p.text_secondary,
            12.0,
            16.0,
        ))
        .child_button(ManaButton::new(
            "lc-dns-reconn",
            "Reconnect",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_DNS_RECONNECT,
                arg: 0,
            }),
        ));
    drawer.child_div(footer)
}

unsafe fn build_stereo_screenshare_settings_drawer(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    let ss = stereo_screenshare::stats_snapshot();

    let mut drawer = Div::new()
        .flex_col()
        .w_full()
        .gap(12.0)
        .p(16.0)
        .bg(p.bg)
        .border_t(1.0)
        .border_color(p.border);

    // Compact Live Stream Status Row
    let (badge_txt, badge_fg, badge_bg, badge_bd) = if ss.stream_active {
        if ss.true_stereo {
            ("TRUE STEREO", p.emerald, p.emerald_soft, p.emerald_border)
        } else {
            ("STREAMING", p.accent, p.accent_soft, p.accent_border)
        }
    } else {
        ("IDLE", p.text_muted, p.surface, p.border)
    };

    let status_bar = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(10.0)
        .w_full()
        .px(12.0)
        .py(10.0)
        .rounded(8.0)
        .bg(p.surface)
        .border(1.0)
        .border_color(if ss.stream_active && ss.true_stereo {
            p.emerald_border
        } else {
            p.border
        })
        .child_div(
            Div::new()
                .flex_row()
                .items_center()
                .gap(8.0)
                .child_div(micro_chip(badge_txt, badge_fg, badge_bg, badge_bd))
                .child_div(txt(
                    &if ss.stream_active {
                        format!(
                            "48 kHz 2ch · ~{} kbps · Gain {:+} dB · Width {}%",
                            ss.est_kbps, cfg.ss_stereo_gain_db, cfg.ss_stereo_width
                        )
                    } else {
                        "Start a screen share to apply stereo audio live.".to_string()
                    },
                    p.text_secondary,
                    12.0,
                    16.0,
                )),
        )
        .child_button(ManaButton::new(
            "lc-ss-tone",
            if ss.tone_active { "Playing..." } else { "Test L/R" },
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_SS_TEST_TONE,
                arg: 0,
            }),
        ));
    drawer = drawer.child_div(status_bar);

    // Quality Presets
    const PRESET_IDS: [&str; 3] = ["lc-ss-p0", "lc-ss-p1", "lc-ss-p2"];
    let mut preset_btns = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    for (i, preset) in stereo_screenshare::ScreensharePreset::ALL.iter().enumerate() {
        preset_btns = preset_btns.child_button(ManaButton::new(
            PRESET_IDS[i],
            preset.label(),
            if preset.matches(cfg) {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_SS_SET_PRESET,
                arg: i as u32,
            }),
        ));
    }
    drawer = drawer.child_div(
        Div::new()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(10.0)
            .w_full()
            .child_div(txt("Quality Preset", p.text_secondary, 12.5, 17.0))
            .child_div(preset_btns),
    );

    // Bitrate Selector
    const BR_IDS: [&str; 6] = [
        "lc-ss-br-0",
        "lc-ss-br-128",
        "lc-ss-br-192",
        "lc-ss-br-256",
        "lc-ss-br-320",
        "lc-ss-br-510",
    ];
    let mut br_btns = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    for (i, &kbps) in stereo_screenshare::BITRATE_PRESETS.iter().enumerate() {
        let lbl = if kbps == 0 {
            "Native".to_string()
        } else {
            format!("{kbps}k")
        };
        br_btns = br_btns.child_button(ManaButton::new(
            BR_IDS[i],
            &lbl,
            if cfg.ss_stereo_bitrate_kbps == kbps {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_SS_SET_BITRATE,
                arg: kbps,
            }),
        ));
    }
    drawer = drawer.child_div(
        Div::new()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(10.0)
            .w_full()
            .child_div(txt("Bitrate", p.text_secondary, 12.5, 17.0))
            .child_div(br_btns),
    );

    drawer = drawer.child_div(divider(p));

    // Stream Gain Trim (-6..+12 dB, soft-limited)
    let gain_row = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(10.0)
        .w_full()
        .child_div(
            Div::new()
                .flex_col()
                .gap(2.0)
                .child_div(txt("Stream Gain", p.text, 12.5, 17.0))
                .child_div(txt("Soft-limited output boost (-6 to +12 dB).", p.text_muted, 11.5, 15.0)),
        )
        .child_div(
            Div::new()
                .flex_row()
                .items_center()
                .gap(6.0)
                .shrink_0()
                .child_button(ManaButton::new(
                    "lc-ss-gm3",
                    "-3 dB",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_SS_GAIN_DELTA, arg: (-3i32) as u32 }),
                ))
                .child_button(ManaButton::new(
                    "lc-ss-gm1",
                    "-1",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_SS_GAIN_DELTA, arg: (-1i32) as u32 }),
                ))
                .child_div(micro_chip(
                    &format!("{:+} dB", cfg.ss_stereo_gain_db),
                    p.text,
                    p.surface,
                    p.border,
                ))
                .child_button(ManaButton::new(
                    "lc-ss-gp1",
                    "+1",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_SS_GAIN_DELTA, arg: 1 }),
                ))
                .child_button(ManaButton::new(
                    "lc-ss-gp3",
                    "+3 dB",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_SS_GAIN_DELTA, arg: 3 }),
                )),
        );
    drawer = drawer.child_div(gain_row);

    // Stereo Width (50%..150%)
    let width_row = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(10.0)
        .w_full()
        .child_div(
            Div::new()
                .flex_col()
                .gap(2.0)
                .child_div(txt("Stereo Width", p.text, 12.5, 17.0))
                .child_div(txt("Mid/Side separation (100% = untouched).", p.text_muted, 11.5, 15.0)),
        )
        .child_div(
            Div::new()
                .flex_row()
                .items_center()
                .gap(6.0)
                .shrink_0()
                .child_button(ManaButton::new(
                    "lc-ss-wm",
                    "-10%",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_SS_WIDTH_DELTA, arg: (-10i32) as u32 }),
                ))
                .child_div(micro_chip(
                    &format!("{}%", cfg.ss_stereo_width),
                    p.text,
                    p.surface,
                    p.border,
                ))
                .child_button(ManaButton::new(
                    "lc-ss-wp",
                    "+10%",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_SS_WIDTH_DELTA, arg: 10 }),
                )),
        );
    drawer = drawer.child_div(width_row).child_div(divider(p));

    // Codec Option Chips
    const CTL_CHIPS: [(u32, &str, &str); 6] = [
        (0, "lc-ss-c0", "CBR"),
        (1, "lc-ss-c1", "CELT Only"),
        (2, "lc-ss-c2", "Music Signal"),
        (3, "lc-ss-c3", "Fullband"),
        (4, "lc-ss-c4", "Disable DTX"),
        (5, "lc-ss-c5", "Disable FEC"),
    ];
    let mut ctl_row = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    for (flag_idx, id, lbl) in CTL_CHIPS {
        let on = match flag_idx {
            0 => cfg.ss_stereo_cbr,
            1 => cfg.ss_stereo_celt,
            2 => cfg.ss_stereo_music,
            3 => cfg.ss_stereo_fullband,
            4 => cfg.ss_stereo_disable_dtx,
            _ => cfg.ss_stereo_disable_fec,
        };
        ctl_row = ctl_row.child_button(ManaButton::new(
            id,
            lbl,
            if on {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_SS_TOGGLE_FLAG,
                arg: flag_idx,
            }),
        ));
    }
    drawer
        .child_div(txt("Opus Codec Options", p.text_secondary, 12.0, 16.0))
        .child_div(ctl_row)
}

unsafe fn build_better_screenshare_settings_drawer(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    let bs = better_screenshare::stats_snapshot();
    let audio_sources = better_screenshare::cached_audio_sources();

    let mut drawer = Div::new()
        .flex_col()
        .w_full()
        .gap(12.0)
        .p(16.0)
        .bg(p.bg)
        .border_t(1.0)
        .border_color(p.border);

    // ── Dev Lab Telemetry Banner ──────────────────────────────────────────────
    let any_hook = bs.native_hooks > 0 || bs.hook_active;
    let (badge_txt, badge_fg, badge_bg, badge_bd) = if any_hook {
        ("DEV LAB · HOOKED", p.emerald, p.emerald_soft, p.emerald_border)
    } else {
        ("DEV LAB · WAITING", p.amber, p.amber_soft, p.amber_border)
    };
    let banner = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(10.0)
        .w_full()
        .px(12.0)
        .py(10.0)
        .rounded(8.0)
        .bg(p.surface)
        .border(1.0)
        .border_color(if any_hook { p.emerald_border } else { p.amber_border })
        .child_div(
            Div::new()
                .flex_row()
                .items_center()
                .flex_wrap()
                .gap(8.0)
                .flex_1()
                .min_w_0()
                .child_div(micro_chip(badge_txt, badge_fg, badge_bg, badge_bd))
                .child_div(txt(
                    &format!(
                        "{}/7 native{} · {} seen · {} patched · {} audio",
                        bs.native_hooks,
                        if bs.hook_active { "+CBOR" } else { "" },
                        bs.frames_seen,
                        bs.patched_frames,
                        bs.audio_br_applied
                    ),
                    p.text_secondary,
                    12.0,
                    16.0,
                )),
        )
        .child_div(
            Div::new()
                .flex_row()
                .items_center()
                .gap(6.0)
                .shrink_0()
                .child_button(ManaButton::new(
                    "lc-bs-vlog",
                    if cfg.bs_dev_verbose_log { "Log: ON" } else { "Log: OFF" },
                    if cfg.bs_dev_verbose_log { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_BS_TOGGLE_OPT, arg: 8 }),
                ))
                .child_button(ManaButton::new(
                    "lc-bs-dump",
                    "Dump Log",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_BS_DUMP_LOG, arg: 0 }),
                ))
                .child_button(ManaButton::new(
                    "lc-bs-clr",
                    "Clear",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_BS_CLEAR_TRACE, arg: 0 }),
                )),
        );
    drawer = drawer.child_div(banner);

    // ── Quick Presets ─────────────────────────────────────────────────────────
    const PRESET_IDS: [&str; 6] = [
        "lc-bs-p0", "lc-bs-p1", "lc-bs-p2", "lc-bs-p3", "lc-bs-p4", "lc-bs-p5",
    ];
    let mut preset_btns = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    for (i, pr) in better_screenshare::BetterScreensharePreset::ALL.iter().enumerate() {
        preset_btns = preset_btns.child_button(ManaButton::new(
            PRESET_IDS[i],
            pr.label(),
            if pr.matches(cfg) { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_SET_PRESET, arg: i as u32 }),
        ));
    }
    drawer = drawer
        .child_div(txt("Presets", p.text_secondary, 12.5, 17.0))
        .child_div(preset_btns)
        .child_div(divider(p));

    // ── Resolution ────────────────────────────────────────────────────────────
    const RES_IDS: [&str; 4] = ["lc-bs-r0", "lc-bs-r1", "lc-bs-r2", "lc-bs-r3"];
    let mut res_btns = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    res_btns = res_btns.child_button(ManaButton::new(
        "lc-bs-res-on",
        if cfg.bs_res_enabled { "ON" } else { "OFF" },
        if cfg.bs_res_enabled { ButtonVariant::Primary } else { ButtonVariant::CriticalSecondary },
        ButtonSize::Sm,
        Some(ClickAction { kind: ACT_BS_TOGGLE_OPT, arg: 0 }),
    ));
    for (i, &(w, h, lbl)) in better_screenshare::RES_PRESETS.iter().enumerate() {
        let sel = cfg.bs_res_enabled && cfg.bs_width == w && cfg.bs_height == h;
        res_btns = res_btns.child_button(ManaButton::new(
            RES_IDS[i],
            lbl,
            if sel { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_SET_RES, arg: i as u32 }),
        ));
    }
    let res_steppers = Div::new()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .child_button(ManaButton::new(
            "lc-bs-wm",
            "W -160",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_WIDTH_DELTA, arg: (-160i32) as u32 }),
        ))
        .child_button(ManaButton::new(
            "lc-bs-wp",
            "W +160",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_WIDTH_DELTA, arg: 160 }),
        ))
        .child_div(micro_chip(
            &format!("{} × {}", cfg.bs_width, cfg.bs_height),
            p.text,
            p.surface,
            p.border,
        ))
        .child_button(ManaButton::new(
            "lc-bs-hm",
            "H -90",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_HEIGHT_DELTA, arg: (-90i32) as u32 }),
        ))
        .child_button(ManaButton::new(
            "lc-bs-hp",
            "H +90",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_HEIGHT_DELTA, arg: 90 }),
        ));
    drawer = drawer
        .child_div(txt("Custom Resolution", p.text, 12.5, 17.0))
        .child_div(res_btns)
        .child_div(res_steppers);

    // ── Framerate (up to 240 fps) ─────────────────────────────────────────────
    const FPS_IDS: [&str; 7] = [
        "lc-bs-f0", "lc-bs-f1", "lc-bs-f2", "lc-bs-f3", "lc-bs-f4", "lc-bs-f5", "lc-bs-f6",
    ];
    let mut fps_btns = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    fps_btns = fps_btns.child_button(ManaButton::new(
        "lc-bs-fps-on",
        if cfg.bs_fps_enabled { "ON" } else { "OFF" },
        if cfg.bs_fps_enabled { ButtonVariant::Primary } else { ButtonVariant::CriticalSecondary },
        ButtonSize::Sm,
        Some(ClickAction { kind: ACT_BS_TOGGLE_OPT, arg: 1 }),
    ));
    for (i, &fps) in better_screenshare::FPS_PRESETS.iter().enumerate() {
        let sel = cfg.bs_fps_enabled && cfg.bs_fps == fps;
        fps_btns = fps_btns.child_button(ManaButton::new(
            FPS_IDS[i],
            &format!("{fps}"),
            if sel { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_SET_FPS, arg: fps }),
        ));
    }
    fps_btns = fps_btns
        .child_button(ManaButton::new(
            "lc-bs-fm",
            "-15",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_FPS_DELTA, arg: (-15i32) as u32 }),
        ))
        .child_div(micro_chip(
            &format!("{} fps", cfg.bs_fps),
            p.text,
            p.surface,
            p.border,
        ))
        .child_button(ManaButton::new(
            "lc-bs-fp",
            "+15",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_FPS_DELTA, arg: 15 }),
        ));
    drawer = drawer
        .child_div(txt("Custom Framerate (15 – 240 fps)", p.text, 12.5, 17.0))
        .child_div(fps_btns);

    // ── Video Bitrate ─────────────────────────────────────────────────────────
    const VBR_IDS: [&str; 6] = [
        "lc-bs-vb0", "lc-bs-vb1", "lc-bs-vb2", "lc-bs-vb3", "lc-bs-vb4", "lc-bs-vb5",
    ];
    let mut vbr_btns = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    vbr_btns = vbr_btns.child_button(ManaButton::new(
        "lc-bs-vbr-on",
        if cfg.bs_vbitrate_enabled { "ON" } else { "OFF" },
        if cfg.bs_vbitrate_enabled { ButtonVariant::Primary } else { ButtonVariant::CriticalSecondary },
        ButtonSize::Sm,
        Some(ClickAction { kind: ACT_BS_TOGGLE_OPT, arg: 2 }),
    ));
    for (i, &kbps) in better_screenshare::VBITRATE_PRESETS_KBPS.iter().enumerate() {
        let sel = cfg.bs_vbitrate_enabled && cfg.bs_vbitrate_kbps == kbps;
        let lbl = if kbps % 1000 == 0 {
            format!("{}M", kbps / 1000)
        } else {
            format!("{:.1}M", kbps as f32 / 1000.0)
        };
        vbr_btns = vbr_btns.child_button(ManaButton::new(
            VBR_IDS[i],
            &lbl,
            if sel { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_SET_VBITRATE, arg: kbps }),
        ));
    }
    vbr_btns = vbr_btns
        .child_button(ManaButton::new(
            "lc-bs-vbm",
            "-500k",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_VBITRATE_DELTA, arg: (-500i32) as u32 }),
        ))
        .child_div(micro_chip(
            &format!("{} kbps", cfg.bs_vbitrate_kbps),
            p.text,
            p.surface,
            p.border,
        ))
        .child_button(ManaButton::new(
            "lc-bs-vbp",
            "+500k",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_VBITRATE_DELTA, arg: 500 }),
        ));
    drawer = drawer
        .child_div(txt("Video Bitrate (Discord SFU typically caps ~10 Mbps)", p.text, 12.5, 17.0))
        .child_div(vbr_btns)
        .child_div(divider(p));

    // ── Audio Bitrate (Disabled automatically if Stereo Screenshare Audio is ON) ──
    if cfg.ss_stereo_enabled {
        let locked_row = Div::new()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(10.0)
            .w_full()
            .px(10.0)
            .py(8.0)
            .rounded(6.0)
            .bg(p.surface)
            .border(1.0)
            .border_color(p.amber_border)
            .child_div(
                Div::new()
                    .flex_col()
                    .gap(2.0)
                    .child_div(txt("Audio Bitrate", p.text_muted, 12.5, 17.0))
                    .child_div(txt(
                        "Disabled while Stereo Screenshare Audio is enabled (turn it off to override audio bitrate here).",
                        p.text_muted,
                        11.5,
                        15.0,
                    )),
            )
            .child_div(micro_chip(
                "MANAGED BY STEREO SCREENSHARE",
                p.amber,
                p.amber_soft,
                p.amber_border,
            ));
        drawer = drawer.child_div(locked_row);
    } else {
        const ABR_IDS: [&str; 6] = [
            "lc-bs-ab0", "lc-bs-ab1", "lc-bs-ab2", "lc-bs-ab3", "lc-bs-ab4", "lc-bs-ab5",
        ];
        let mut abr_btns = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
        abr_btns = abr_btns.child_button(ManaButton::new(
            "lc-bs-abr-on",
            if cfg.bs_abitrate_enabled { "ON" } else { "OFF" },
            if cfg.bs_abitrate_enabled { ButtonVariant::Primary } else { ButtonVariant::CriticalSecondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_TOGGLE_OPT, arg: 3 }),
        ));
        for (i, &kbps) in better_screenshare::ABITRATE_PRESETS_KBPS.iter().enumerate() {
            let sel = cfg.bs_abitrate_enabled && cfg.bs_abitrate_kbps == kbps;
            abr_btns = abr_btns.child_button(ManaButton::new(
                ABR_IDS[i],
                &format!("{kbps}k"),
                if sel { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                ButtonSize::Sm,
                Some(ClickAction { kind: ACT_BS_SET_ABITRATE, arg: kbps }),
            ));
        }
        drawer = drawer
            .child_div(txt(
                &format!("Audio Bitrate (M7 applied {}×)", bs.audio_br_applied),
                p.text,
                12.5,
                17.0,
            ))
            .child_div(abr_btns);
    }

    drawer = drawer.child_div(divider(p));

    // ── Video Codec ───────────────────────────────────────────────────────────
    const CODEC_IDS: [&str; 6] = [
        "lc-bs-c0", "lc-bs-c1", "lc-bs-c2", "lc-bs-c3", "lc-bs-c4", "lc-bs-c5",
    ];
    let mut codec_btns = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    for (i, &c) in VideoCodec::ALL.iter().enumerate() {
        codec_btns = codec_btns.child_button(ManaButton::new(
            CODEC_IDS[i],
            c.label(),
            if cfg.bs_codec == c { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_SET_CODEC, arg: c as u32 }),
        ));
    }
    drawer = drawer.child_div(
        Div::new()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(10.0)
            .w_full()
            .child_div(txt("Video Codec", p.text, 12.5, 17.0))
            .child_div(codec_btns),
    );

    // ── Keyframe Interval ─────────────────────────────────────────────────────
    const KF_IDS: [&str; 6] = [
        "lc-bs-kf0", "lc-bs-kf1", "lc-bs-kf2", "lc-bs-kf3", "lc-bs-kf4", "lc-bs-kf5",
    ];
    let mut kf_btns = Div::new().flex_row().flex_wrap().items_center().gap(6.0);
    kf_btns = kf_btns.child_button(ManaButton::new(
        "lc-bs-kf-on",
        if cfg.bs_keyframe_enabled { "ON" } else { "OFF" },
        if cfg.bs_keyframe_enabled { ButtonVariant::Primary } else { ButtonVariant::CriticalSecondary },
        ButtonSize::Sm,
        Some(ClickAction { kind: ACT_BS_TOGGLE_OPT, arg: 4 }),
    ));
    for (i, &ms) in better_screenshare::KEYFRAME_PRESETS_MS.iter().enumerate() {
        let lbl = if ms == 0 {
            "Auto".to_string()
        } else {
            format!("{}s", ms / 1000)
        };
        let sel = cfg.bs_keyframe_enabled && cfg.bs_keyframe_ms == ms;
        kf_btns = kf_btns.child_button(ManaButton::new(
            KF_IDS[i],
            &lbl,
            if sel { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_SET_KEYFRAME, arg: ms }),
        ));
    }
    drawer = drawer.child_div(
        Div::new()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(10.0)
            .w_full()
            .child_div(txt("Keyframe Interval", p.text, 12.5, 17.0))
            .child_div(kf_btns),
    );

    // ── HDR Capture ───────────────────────────────────────────────────────────
    drawer = drawer.child_div(open_toggle_row(
        p,
        "HDR Capture",
        "Forces `hdr_capture_mode = always` on screen capture settings (requires HDR display & HEVC/AV1).",
        cfg.bs_hdr_enabled,
        "lc-bs-hdr",
        ClickAction { kind: ACT_BS_TOGGLE_OPT, arg: 5 },
    ));

    drawer = drawer.child_div(divider(p));

    // ── Audio Source Override ─────────────────────────────────────────────────
    let asrc_hdr = Div::new()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(10.0)
        .w_full()
        .child_div(
            Div::new()
                .flex_col()
                .gap(2.0)
                .child_div(txt("Audio Source Override", p.text, 12.5, 17.0))
                .child_div(txt(
                    &if cfg.bs_audio_src_enabled && cfg.bs_audio_src_pid != 0 {
                        format!(
                            "Active PID {} · Loopback: {}",
                            cfg.bs_audio_src_pid,
                            if cfg.bs_audio_loopback { "ON" } else { "OFF" }
                        )
                    } else {
                        "Default (captures shared window/screen audio).".to_string()
                    },
                    p.text_muted,
                    11.5,
                    15.0,
                )),
        )
        .child_div(
            Div::new()
                .flex_row()
                .items_center()
                .gap(6.0)
                .shrink_0()
                .child_button(ManaButton::new(
                    "lc-bs-as-on",
                    if cfg.bs_audio_src_enabled { "ON" } else { "OFF" },
                    if cfg.bs_audio_src_enabled { ButtonVariant::Primary } else { ButtonVariant::CriticalSecondary },
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_BS_TOGGLE_OPT, arg: 6 }),
                ))
                .child_button(ManaButton::new(
                    "lc-bs-as-lb",
                    if cfg.bs_audio_loopback { "Loopback: ON" } else { "Loopback: OFF" },
                    if cfg.bs_audio_loopback { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_BS_TOGGLE_OPT, arg: 7 }),
                ))
                .child_button(ManaButton::new(
                    "lc-bs-as-ref",
                    "Refresh",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_BS_REFRESH_AUDIO_SRC, arg: 0 }),
                ))
                .child_button(ManaButton::new(
                    "lc-bs-as-def",
                    "Default",
                    ButtonVariant::Secondary,
                    ButtonSize::Sm,
                    Some(ClickAction { kind: ACT_BS_SET_AUDIO_PID, arg: 0 }),
                )),
        );
    drawer = drawer.child_div(asrc_hdr);

    const APP_IDS: [&str; 8] = [
        "lc-bs-a0", "lc-bs-a1", "lc-bs-a2", "lc-bs-a3",
        "lc-bs-a4", "lc-bs-a5", "lc-bs-a6", "lc-bs-a7",
    ];
    let mut app_row = Div::new().flex_row().flex_wrap().w_full().items_center().gap(6.0);
    for (i, src) in audio_sources.iter().take(8).enumerate() {
        let sel = cfg.bs_audio_src_enabled && cfg.bs_audio_src_pid == src.pid;
        app_row = app_row.child_button(ManaButton::new(
            APP_IDS[i],
            &format!("{} ({})", src.label, src.pid),
            if sel { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_SET_AUDIO_PID, arg: src.pid }),
        ));
    }
    if !audio_sources.is_empty() {
        drawer = drawer.child_div(app_row);
    }

    drawer = drawer.child_div(divider(p));

    // ── Dev Lab Method Switchboard (M1..M7) ───────────────────────────────────
    const METH_IDS: [&str; 7] = [
        "lc-bs-m1", "lc-bs-m2", "lc-bs-m3", "lc-bs-m4", "lc-bs-m5", "lc-bs-m6", "lc-bs-m7",
    ];
    let mut meth_row = Div::new().flex_row().flex_wrap().w_full().items_center().gap(6.0);
    for (i, &(bit, tag, name)) in better_screenshare::METHOD_LIST.iter().enumerate() {
        let on = (cfg.bs_dev_methods_mask & bit) != 0;
        meth_row = meth_row.child_button(ManaButton::new(
            METH_IDS[i],
            &format!("{tag} {name}"),
            if on { ButtonVariant::Primary } else { ButtonVariant::Secondary },
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BS_TOGGLE_METHOD, arg: bit }),
        ));
    }
    drawer = drawer
        .child_div(txt("Dev Lab Methods Switchboard", p.text_secondary, 12.0, 16.0))
        .child_div(meth_row);

    // ── Live MediaCore Trace ──────────────────────────────────────────────────
    let mut trace_box = Div::new()
        .flex_col()
        .w_full()
        .gap(4.0)
        .p(10.0)
        .rounded(6.0)
        .bg(p.surface)
        .border(1.0)
        .border_color(p.border)
        .child_div(txt(
            &if bs.last_op.is_empty() {
                "Live MediaCore Trace (start a screen share to inspect calls)".to_string()
            } else {
                format!("Live MediaCore Trace · Last op: {}", bs.last_op)
            },
            p.text_secondary,
            11.5,
            15.0,
        ));
    if bs.recent_trace.is_empty() {
        trace_box = trace_box.child_div(txt(
            "No watched video/capture calls captured yet.",
            p.text_muted,
            11.0,
            14.0,
        ));
    } else {
        for line in bs.recent_trace.iter().take(6) {
            let trimmed = if line.chars().count() > 115 {
                let mut s: String = line.chars().take(114).collect();
                s.push('…');
                s
            } else {
                line.clone()
            };
            let col = if trimmed.starts_with("PATCH") {
                p.emerald
            } else {
                p.text_muted
            };
            trace_box = trace_box.child_div(txt(&trimmed, col, 11.0, 14.5));
        }
    }

    drawer.child_div(trace_box)
}

// ============================================================================
// TAB 2: CHANGELOG (Live GitHub Releases Feed)
// ============================================================================

unsafe fn build_changelog_page(p: &ThemePalette, state: &ChangelogFetchState) -> Div {
    let mut page = Div::new().flex_col().w_full().gap(18.0);

    let hdr_btns = Div::new()
        .flex_row()
        .items_center()
        .gap(8.0)
        .shrink_0()
        .child_button(ManaButton::new(
            "lc-cl-ref",
            "Refresh",
            ButtonVariant::Primary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_REFRESH_CHANGELOG,
                arg: 0,
            }),
        ))
        .child_button(ManaButton::new(
            "lc-cl-gh",
            "GitHub Releases",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_OPEN_UPDATE_RELEASE,
                arg: 0,
            }),
        ));

    page = page.child_div(page_heading(
        p,
        "Changelog",
        "",
        Some(hdr_btns),
    ));

    page = page.child_div(divider(p));

    match state {
        ChangelogFetchState::Idle | ChangelogFetchState::Loading => {
            page = page.child_div(
                item_card(p, 18.0)
                    .gap(6.0)
                    .child_div(status_pill(
                        p.amber,
                        p.amber,
                        p.amber_soft,
                        p.amber_border,
                        "FETCHING FROM GITHUB",
                    ))
                    .child_div(txt(
                        "Loading release history from api.github.com/repos/99f9/leetcord/releases...",
                        p.text_secondary,
                        12.5,
                        17.0,
                    )),
            );
        }
        ChangelogFetchState::Loaded(releases) => {
            const REL_IDS: [&str; 8] = [
                "lc-rel-0", "lc-rel-1", "lc-rel-2", "lc-rel-3", "lc-rel-4", "lc-rel-5", "lc-rel-6",
                "lc-rel-7",
            ];
            for (idx, rel) in releases.iter().take(8).enumerate() {
                let (imp_fg, imp_bg, imp_bd) = match rel.importance {
                    UpdateImportance::Critical => (p.rose, p.rose_soft, p.rose_border),
                    UpdateImportance::Recommended => (p.accent, p.accent_soft, p.accent_border),
                    UpdateImportance::Hotfix => (p.amber, p.amber_soft, p.amber_border),
                };

                let mut rcard = item_card(p, 16.0).gap(8.0);
                let rtop = Div::new()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .w_full()
                    .child_div(
                        Div::new()
                            .flex_row()
                            .items_center()
                            .flex_wrap()
                            .gap(8.0)
                            .child_div(micro_chip(&rel.tag, p.cta_text, p.cta_bg, p.cta_bg))
                            .child_div(txt(&rel.title, p.text, 14.5, 19.0))
                            .child_div(micro_chip(rel.importance.label(), imp_fg, imp_bg, imp_bd))
                            .child_div(txt(&rel.published_date, p.text_muted, 11.5, 15.0)),
                    )
                    .child_button(ManaButton::new(
                        REL_IDS[idx],
                        "View",
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        Some(ClickAction {
                            kind: ACT_OPEN_RELEASE_INDEX,
                            arg: idx as u32,
                        }),
                    ));
                rcard = rcard.child_div(rtop);

                if let Some(ref sum) = rel.summary {
                    rcard = rcard.child_div(
                        Div::new()
                            .px(10.0)
                            .py(6.0)
                            .rounded(6.0)
                            .bg(p.bg)
                            .border(1.0)
                            .border_color(p.border)
                            .child_div(txt(sum, p.text, 12.5, 16.5)),
                    );
                }

                let mut lines_col = Div::new().flex_col().gap(3.0).w_full();
                for line in &rel.lines {
                    lines_col = lines_col.child_div(txt(line, p.text_secondary, 12.5, 17.5));
                }
                if rel.lines.is_empty() {
                    lines_col = lines_col.child_div(txt(
                        "No release body provided on GitHub.",
                        p.text_muted,
                        12.0,
                        16.0,
                    ));
                }
                rcard = rcard.child_div(lines_col);
                page = page.child_div(rcard);
            }
        }
        ChangelogFetchState::NoReleasesYet | ChangelogFetchState::Error(_) => {
            let notice = match state {
                ChangelogFetchState::Error(e) => {
                    format!("Could not reach GitHub ({e}). Showing local build notes:")
                }
                _ => format!(
                    "No published GitHub release on 99f9/leetcord yet. Showing local v{} build notes:",
                    updater::APP_VERSION
                ),
            };
            page = page.child_div(txt(&notice, p.text_secondary, 12.5, 17.0));

            let mut local_card = item_card(p, 16.0).gap(8.0);
            local_card = local_card.child_div(
                Div::new()
                    .flex_row()
                    .items_center()
                    .gap(8.0)
                    .child_div(micro_chip(
                        &format!("v{}", updater::APP_VERSION),
                        p.cta_text,
                        p.cta_bg,
                        p.cta_bg,
                    ))
                    .child_div(txt("Leetcord Native Settings (Local Build)", p.text, 14.5, 19.0))
                    .child_div(micro_chip("CURRENT", p.emerald, p.emerald_soft, p.emerald_border)),
            );
            let local_notes = [
                "- 5 native settings tabs under Leetcord (Home, Plugins, Changelog, Backup & Restore, Updater)",
                "- Phoenix Stereo v2.1.0: 510 kbps CELT stereo mic, dB gain boost, and APM mono fix",
                "- Message Logger v2.0.0: local-only red text/overlay deletes, multi-edit diffs, search, and export",
                "- Silent Typing v1.0.0: blocks outgoing typing indicators with per-channel exceptions",
                "- No Telemetry v1.0.0: blocks /science analytics, /metrics/v2, and Sentry reports",
                "- Built-in auto-updater with background download and restart to apply",
                "- Auto-offset finder for Discord Phoenix Stable 2.0, Canary 2.0, and Beta",
            ];
            for n in local_notes {
                local_card = local_card.child_div(txt(n, p.text_secondary, 12.5, 17.5));
            }
            page = page.child_div(local_card);
        }
    }

    page
}

// ============================================================================
// TAB 4: BACKUP & RESTORE (Native Discord Settings Flow)
// ============================================================================

unsafe fn build_backup_page(p: &ThemePalette, cfg: &LeetcordConfig) -> Div {
    let mut page = Div::new().flex_col().w_full().gap(20.0);

    page = page.child_div(page_heading(p, "Backup & Restore", "", None));

    page = page.child_div(open_toggle_row(
        p,
        "Include Message Logs",
        "",
        cfg.backup_include_msglog,
        "lc-bkp-inc",
        ClickAction {
            kind: ACT_BACKUP_TOGGLE_LOGS,
            arg: 0,
        },
    ));

    let act_bar = Div::new()
        .flex_row()
        .flex_wrap()
        .gap(8.0)
        .w_full()
        .child_button(ManaButton::new(
            "lc-bkp-new",
            "Create Snapshot",
            ButtonVariant::Primary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BACKUP_CREATE, arg: 0 }),
        ))
        .child_button(ManaButton::new(
            "lc-bkp-desk",
            "Export to Desktop",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BACKUP_EXPORT_DESKTOP, arg: 0 }),
        ))
        .child_button(ManaButton::new(
            "lc-bkp-cp",
            "Copy to Clipboard",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BACKUP_COPY_CLIPBOARD, arg: 0 }),
        ))
        .child_button(ManaButton::new(
            "lc-bkp-imp",
            "Restore from Clipboard",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BACKUP_IMPORT_CLIPBOARD, arg: 0 }),
        ))
        .child_button(ManaButton::new(
            "lc-bkp-dir",
            "Open Backups Folder",
            ButtonVariant::Secondary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_BACKUP_OPEN_FOLDER, arg: 0 }),
        ));
    page = page.child_div(act_bar);

    page = page.child_div(divider(p));

    // Saved Snapshots Section
    let backups = config::list_backups();
    page = page.child_div(section_title(
        p,
        &format!("Saved Snapshots ({})", backups.len()),
        Some(&config::backups_dir().to_string_lossy()),
    ));

    if backups.is_empty() {
        page = page.child_div(
            item_card(p, 16.0).child_div(txt(
                "No snapshots saved yet. Click 'Create Snapshot' above to save your current settings.",
                p.text_secondary,
                12.5,
                17.0,
            )),
        );
    } else {
        const RST_IDS: [&str; 16] = [
            "lc-br-0", "lc-br-1", "lc-br-2", "lc-br-3", "lc-br-4", "lc-br-5", "lc-br-6", "lc-br-7",
            "lc-br-8", "lc-br-9", "lc-br-10", "lc-br-11", "lc-br-12", "lc-br-13", "lc-br-14",
            "lc-br-15",
        ];
        const DEL_IDS: [&str; 16] = [
            "lc-bd-0", "lc-bd-1", "lc-bd-2", "lc-bd-3", "lc-bd-4", "lc-bd-5", "lc-bd-6", "lc-bd-7",
            "lc-bd-8", "lc-bd-9", "lc-bd-10", "lc-bd-11", "lc-bd-12", "lc-bd-13", "lc-bd-14",
            "lc-bd-15",
        ];
        let mut snap_card = Div::new()
            .flex_col()
            .w_full()
            .rounded(12.0)
            .bg(p.surface)
            .border(1.0)
            .border_color(p.border);

        for (idx, b) in backups.iter().take(16).enumerate() {
            let sz = if b.size_bytes >= 1024 {
                format!("{:.1} KB", b.size_bytes as f64 / 1024.0)
            } else {
                format!("{} B", b.size_bytes)
            };
            let is_last = idx + 1 == backups.len().min(16);
            let mut row = Div::new()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(10.0)
                .w_full()
                .px(16.0)
                .py(11.0)
                .child_div(
                    Div::new()
                        .flex_col()
                        .gap(2.0)
                        .flex_1()
                        .min_w_0()
                        .child_div(txt(&b.filename, p.text, 13.5, 18.0))
                        .child_div(txt(
                            &format!(
                                "{sz} · {}",
                                if b.has_msglog { "Settings + Message Logs" } else { "Settings Only" }
                            ),
                            p.text_muted,
                            11.5,
                            15.0,
                        )),
                )
                .child_div(
                    Div::new()
                        .flex_row()
                        .items_center()
                        .gap(6.0)
                        .shrink_0()
                        .child_button(ManaButton::new(
                            RST_IDS[idx],
                            "Restore",
                            ButtonVariant::Primary,
                            ButtonSize::Sm,
                            Some(ClickAction {
                                kind: ACT_BACKUP_RESTORE_INDEX,
                                arg: idx as u32,
                            }),
                        ))
                        .child_button(ManaButton::new(
                            DEL_IDS[idx],
                            "Delete",
                            ButtonVariant::CriticalSecondary,
                            ButtonSize::Sm,
                            Some(ClickAction {
                                kind: ACT_BACKUP_DELETE_INDEX,
                                arg: idx as u32,
                            }),
                        )),
                );
            if !is_last {
                row = row.border_b(1.0).border_color(p.border);
            }
            snap_card = snap_card.child_div(row);
        }
        page = page.child_div(snap_card);
    }

    page = page.child_div(divider(p));

    // Danger Zone Row
    page = page.child_div(open_setting_row(
        p,
        Some(p.rose),
        "Reset Settings",
        "",
        None,
        Some(ManaButton::new(
            "lc-bkp-rstdef",
            "Reset Defaults",
            ButtonVariant::CriticalSecondary,
            ButtonSize::Sm,
            Some(ClickAction {
                kind: ACT_BACKUP_RESET_DEFAULTS,
                arg: 0,
            }),
        )),
    ));

    page
}

// ============================================================================
// TAB 5: UPDATER (Auto-Update Policy + Live Status Card + One-Click Apply)
// ============================================================================

unsafe fn build_updater_page(
    p: &ThemePalette,
    cfg: &LeetcordConfig,
    upd: &crate::UpdateRuntimeState,
) -> Div {
    let mut page = Div::new().flex_col().w_full().gap(20.0);

    let (pill_lbl, pill_dot, pill_fg, pill_bg, pill_bd) = if upd.checking || upd.staging {
        ("WORKING", p.amber, p.amber, p.amber_soft, p.amber_border)
    } else if upd.staged_version.is_some() {
        ("STAGED · READY", p.emerald, p.emerald, p.emerald_soft, p.emerald_border)
    } else if upd.available.is_some() {
        ("UPDATE AVAILABLE", p.amber, p.amber, p.amber_soft, p.amber_border)
    } else {
        ("UP TO DATE", p.emerald, p.emerald, p.emerald_soft, p.emerald_border)
    };

    page = page.child_div(page_heading(
        p,
        "Updater",
        &format!(
            "Installed v{} · Source: github.com/99f9/leetcord{}",
            updater::APP_VERSION,
            if upd.last_checked.is_empty() {
                String::new()
            } else {
                format!(" · Last checked {}", upd.last_checked)
            }
        ),
        Some(status_pill(pill_dot, pill_fg, pill_bg, pill_bd, pill_lbl)),
    ));

    // Live Release Status Card
    let mut status_card = item_card(p, 16.0).gap(10.0);
    status_card = status_card.child_div(txt(&upd.last_status, p.text, 14.0, 19.0));
    if let Some(ref info) = upd.available {
        status_card = status_card.child_div(txt(
            &format!(
                "Release: {} -> {}  [{}]",
                info.current_version,
                info.latest_version,
                info.importance.label()
            ),
            p.accent,
            12.5,
            16.5,
        ));
        if let Some(ref msg) = info.message {
            status_card = status_card.child_div(txt(&format!("Notes: {msg}"), p.text_secondary, 12.5, 17.0));
        }
    }
    if let Some(ref err) = upd.stage_error {
        status_card = status_card.child_div(txt(&format!("Error: {err}"), p.rose, 12.5, 16.5));
    }

    let mut act_row = Div::new().flex_row().flex_wrap().gap(8.0);
    act_row = act_row.child_button(ManaButton::new(
        "lc-upd-chk",
        if upd.checking { "Checking..." } else { "Check Now" },
        ButtonVariant::Primary,
        ButtonSize::Sm,
        Some(ClickAction { kind: ACT_UPDATE_CHECK_NOW, arg: 0 }),
    ));
    if let Some(ref sv) = upd.staged_version {
        act_row = act_row.child_button(ManaButton::new(
            "lc-upd-apply",
            &format!("Update to {sv} & Restart"),
            ButtonVariant::Primary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_UPDATE_APPLY_RESTART, arg: 0 }),
        ));
    } else if upd.available.is_some() {
        act_row = act_row.child_button(ManaButton::new(
            "lc-upd-stage",
            if upd.staging { "Downloading..." } else { "Download & Stage Update" },
            ButtonVariant::Primary,
            ButtonSize::Sm,
            Some(ClickAction { kind: ACT_UPDATE_STAGE_NOW, arg: 0 }),
        ));
    }
    act_row = act_row.child_button(ManaButton::new(
        "lc-upd-open",
        "Open Release Page",
        ButtonVariant::Secondary,
        ButtonSize::Sm,
        Some(ClickAction { kind: ACT_OPEN_UPDATE_RELEASE, arg: 0 }),
    ));
    status_card = status_card.child_div(act_row);
    page = page.child_div(status_card);

    page = page.child_div(divider(p));

    // Auto-Update Policy (open Discord-native toggle rows!)
    page = page
        .child_div(section_title(p, "Preferences", None))
        .child_div(open_toggle_row(
            p,
            "Auto-Update",
            "Install updates on next restart.",
            cfg.auto_update,
            "lc-upd-auto",
            ClickAction { kind: ACT_UPDATE_TOGGLE_AUTO, arg: 0 },
        ))
        .child_div(open_toggle_row(
            p,
            "Check on Startup",
            "",
            cfg.check_updates_on_start,
            "lc-upd-start",
            ClickAction { kind: ACT_UPDATE_TOGGLE_STARTUP, arg: 0 },
        ))
        .child_div(divider(p))
        .child_div(txt(
            &format!("Install folder: {}", crate::dll_dir().display()),
            p.text_muted,
            12.0,
            16.0,
        ));

    page
}

// ============================================================================
// Mandatory Critical Update Lock Screen
// ============================================================================

unsafe fn build_critical_update_lock(
    p: &ThemePalette,
    info: &updater::UpdateInfo,
    upd: &crate::UpdateRuntimeState,
) -> Div {
    let mut box_card = Div::new()
        .flex_col()
        .w_full()
        .gap(14.0)
        .p(20.0)
        .rounded(12.0)
        .bg(p.surface)
        .border(1.5)
        .border_color(p.rose);

    box_card = box_card.child_div(status_pill(
        p.rose,
        p.rose,
        p.rose_soft,
        p.rose_border,
        "CRITICAL UPDATE REQUIRED",
    ));
    box_card = box_card.child_div(txt(
        &format!("Leetcord {} -> {}", info.current_version, info.latest_version),
        p.text,
        20.0,
        24.0,
    ));
    if let Some(ref m) = info.message {
        box_card = box_card.child_div(txt(m, p.text_secondary, 13.0, 18.0));
    }
    box_card = box_card.child_div(txt(
        "Plugins are paused until this critical update is installed. Your settings and logs are preserved.",
        p.text_muted,
        12.5,
        17.0,
    ));

    let mut btns = Div::new().flex_row().flex_wrap().gap(8.0);
    if upd.staged_version.is_some() {
        btns = btns.child_button(ManaButton::new(
            "lc-crit-apply",
            "Install Staged Update & Restart",
            ButtonVariant::CriticalPrimary,
            ButtonSize::Md,
            Some(ClickAction { kind: ACT_UPDATE_APPLY_RESTART, arg: 0 }),
        ));
    } else {
        btns = btns.child_button(ManaButton::new(
            "lc-crit-stage",
            if upd.staging { "Downloading..." } else { "Auto-Download Update" },
            ButtonVariant::CriticalPrimary,
            ButtonSize::Md,
            Some(ClickAction { kind: ACT_UPDATE_STAGE_NOW, arg: 0 }),
        ));
    }
    btns = btns.child_button(ManaButton::new(
        "lc-crit-open",
        "Open Release on GitHub",
        ButtonVariant::Secondary,
        ButtonSize::Md,
        Some(ClickAction { kind: ACT_OPEN_UPDATE_RELEASE, arg: 0 }),
    ));
    box_card = box_card.child_div(btns);
    box_card
}

// ============================================================================
// Win32 Keyboard Subclass (for live plugin search input) & Browser Opener
// ============================================================================

const WM_KEYDOWN: u32 = 0x0100;
const WM_CHAR: u32 = 0x0102;
const VK_BACK: usize = 0x08;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;
const SUBCLASS_ID: usize = 0x4C43_5048;

#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> isize;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcessId() -> u32;
}

#[link(name = "comctl32")]
extern "system" {
    fn SetWindowSubclass(
        hwnd: isize,
        pfn_subclass: unsafe extern "system" fn(isize, u32, usize, isize, usize, usize) -> isize,
        uid_subclass: usize,
        dw_ref_data: usize,
    ) -> i32;
    fn DefSubclassProc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: isize,
        op: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> *mut c_void;
}

fn open_url_in_browser(url: &str) {
    let mut op: Vec<u16> = "open".encode_utf16().collect();
    op.push(0);
    let mut file: Vec<u16> = url.encode_utf16().collect();
    file.push(0);
    unsafe {
        ShellExecuteW(0, op.as_ptr(), file.as_ptr(), ptr::null(), ptr::null(), 5);
    }
}

fn install_keyboard_subclass_on_main_thread() {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd == 0 {
            return;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != GetCurrentProcessId() {
            return;
        }
        if SetWindowSubclass(hwnd, hub_keyboard_subclass, SUBCLASS_ID, 0) != 0 {
            DISCORD_HWND.store(hwnd, Ordering::Release);
            SUBCLASS_INSTALLED.store(true, Ordering::Release);
        }
    }
}

unsafe extern "system" fn hub_keyboard_subclass(
    hwnd: isize,
    msg: u32,
    wparam: usize,
    lparam: isize,
    _uid_subclass: usize,
    _dw_ref_data: usize,
) -> isize {
    if HUB_ACTIVE.load(Ordering::Acquire) && SEARCH_FOCUSED_FAST.load(Ordering::Acquire) {
        if msg == WM_KEYDOWN {
            if wparam == VK_ESCAPE || wparam == VK_RETURN {
                let apply_font = wparam == VK_RETURN;
                SEARCH_FOCUSED_FAST.store(false, Ordering::Release);
                let mut font_to_save: Option<String> = None;
                if let Ok(mut s) = state_lock().lock() {
                    if s.search_target == SearchTarget::FontInput && apply_font {
                        font_to_save = Some(s.font_draft.trim().to_string());
                    }
                    s.search_target = SearchTarget::None;
                    s.status_note.clear();
                }
                if let Some(chosen) = font_to_save {
                    config::update(|c| c.ui_font = chosen.clone());
                    set_note(
                        if chosen.is_empty() {
                            "Restored Discord default font.".to_string()
                        } else {
                            format!("Applied custom font \"{chosen}\".")
                        },
                        false,
                    );
                }
                gpui::notify_user_settings_from_main_thread();
                return 0;
            }
            if wparam == VK_BACK {
                if let Ok(mut s) = state_lock().lock() {
                    match s.search_target {
                        SearchTarget::Plugins => {
                            s.search.pop();
                        }
                        SearchTarget::History => {
                            s.msglog_history_search.pop();
                            s.msglog_history_page = 0;
                        }
                        SearchTarget::FontInput => {
                            s.font_draft.pop();
                        }
                        SearchTarget::None => {}
                    }
                }
                gpui::notify_user_settings_from_main_thread();
                return 0;
            }
        } else if msg == WM_CHAR {
            let ch = char::from_u32(wparam as u32);
            if let Some(c) = ch {
                if !c.is_control() {
                    if let Ok(mut s) = state_lock().lock() {
                        match s.search_target {
                            SearchTarget::Plugins => {
                                if s.search.len() < 48 {
                                    s.search.push(c);
                                }
                            }
                            SearchTarget::History => {
                                if s.msglog_history_search.len() < 64 {
                                    s.msglog_history_search.push(c);
                                    s.msglog_history_page = 0;
                                }
                            }
                            SearchTarget::FontInput => {
                                if s.font_draft.len() < 48 {
                                    s.font_draft.push(c);
                                }
                            }
                            SearchTarget::None => {}
                        }
                    }
                    gpui::notify_user_settings_from_main_thread();
                    return 0;
                }
            }
        }
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}
