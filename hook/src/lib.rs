//! Discord Phoenix Native Built-In Plugin Hub (GPUI + Mana Injection)
//!
//! Injects a native **"Phoenix Mods"** category and **"Plugin Hub"** tab directly
//! inside Discord Phoenix's GPUI User Settings sidebar, and renders the complete
//! interactive Plugin Hub page **100% natively inside GPUI** (zero external windows).
//!
//! Includes a built-in Auto-Offset Finder that dynamically discovers all 17 Settings
//! and GPUI/Mana RVAs from Discord.exe whenever a version is not cached or on GitHub.

pub mod config;
pub mod detour;
pub mod gpui;
pub mod native_menu;
pub mod offsets;
pub mod plugin_hub;
pub mod plugins;
pub mod ui_kit;
pub mod update_toast;
pub mod updater;

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use offsets::{PeView, SettingsOffsets};

const CUSTOM_CATEGORY_NAME: &[u8] = b"Leetcord";

pub const LEETCORD_TAB_COUNT: usize = 5;
const TAB_TITLES: [&[u8]; LEETCORD_TAB_COUNT] = [
    b"Home",
    b"Plugins",
    b"Changelog",
    b"Backup & Restore",
    b"Updater",
];

/// Static 5-entry `SettingsSection` slice injected into `category_table[staff_idx]` at runtime
/// (zero disk patching). Populated during `init_hooks` from the 3 Staff-Only IDs + 2 unused IDs
/// (`0x04`, `0x05`) so Discord Phoenix's own left sidebar renders all 5 Leetcord tabs!
static mut LEETCORD_SIDEBAR_SECTIONS: [u8; LEETCORD_TAB_COUNT] = [0x18, 0x16, 0x17, 0x04, 0x05];
static SIDEBAR_PATCHED_COUNT: AtomicU32 = AtomicU32::new(1);
static USER_SETTINGS_PTR: AtomicUsize = AtomicUsize::new(0);

#[inline]
pub fn leetcord_tab_for_section_id(sec_id: u8) -> Option<usize> {
    let n = (SIDEBAR_PATCHED_COUNT.load(Ordering::Acquire) as usize).min(LEETCORD_TAB_COUNT);
    unsafe {
        for i in 0..n {
            if LEETCORD_SIDEBAR_SECTIONS[i] == sec_id {
                return Some(i);
            }
        }
    }
    None
}

/// Switches Discord Phoenix's active left-sidebar tab to one of Leetcord's 6 native tabs (`0..6`).
pub fn switch_sidebar_tab(tab_idx: usize, app: *mut u8) {
    let n = (SIDEBAR_PATCHED_COUNT.load(Ordering::Acquire) as usize).min(LEETCORD_TAB_COUNT);
    if tab_idx >= n {
        return;
    }
    let us_ptr = USER_SETTINGS_PTR.load(Ordering::Acquire) as *mut u8;
    let off = SECTION_ID_OFFSET.load(Ordering::Relaxed) as usize;
    if !us_ptr.is_null() && off != 0 {
        unsafe {
            let cur = *us_ptr.add(off);
            // Only mutate if `UserSettings` is currently on one of our own Leetcord tabs
            if leetcord_tab_for_section_id(cur).is_some() {
                *us_ptr.add(off) = LEETCORD_SIDEBAR_SECTIONS[tab_idx];
                gpui::notify_user_settings(app);
            }
        }
    }
}

// ============================================================================
// Runtime Hook Addresses, Host Info & Live Auto-Updater State
// ============================================================================

#[derive(Clone, Debug, Default)]
pub struct UpdateRuntimeState {
    pub checking: bool,
    pub last_checked: String,
    pub last_status: String,
    pub available: Option<updater::UpdateInfo>,
    pub staging: bool,
    pub staged_version: Option<String>,
    pub stage_error: Option<String>,
}

static INITIALIZED: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static CRITICAL_UPDATE_LOCK: AtomicBool = AtomicBool::new(false);
static UPDATE_STATE: OnceLock<Mutex<UpdateRuntimeState>> = OnceLock::new();
static HOST_INFO: OnceLock<(String, String)> = OnceLock::new();
static SETTINGS_HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static SETTINGS_HOOKS_TOTAL: AtomicU32 = AtomicU32::new(4);
static DLL_MODULE: AtomicUsize = AtomicUsize::new(0);

fn update_state_lock() -> &'static Mutex<UpdateRuntimeState> {
    UPDATE_STATE.get_or_init(|| {
        Mutex::new(UpdateRuntimeState {
            staged_version: updater::staged_update_version(&dll_dir()),
            last_status: "Not checked yet".into(),
            ..Default::default()
        })
    })
}

pub fn is_shutdown_requested() -> bool {
    SHUTDOWN_REQUESTED.load(Ordering::Acquire)
}

pub fn is_critical_update_locked() -> bool {
    CRITICAL_UPDATE_LOCK.load(Ordering::Relaxed)
}

pub fn host_exe_info() -> (String, String) {
    HOST_INFO
        .get()
        .cloned()
        .unwrap_or_else(|| ("unknown".into(), String::new()))
}

pub fn settings_hooks_counts() -> (u32, u32) {
    (
        SETTINGS_HOOKS_ACTIVE.load(Ordering::Relaxed),
        SETTINGS_HOOKS_TOTAL.load(Ordering::Relaxed),
    )
}

pub fn current_pid() -> u32 {
    unsafe { GetCurrentProcessId() }
}

pub fn update_state_snapshot() -> UpdateRuntimeState {
    update_state_lock()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn available_update() -> Option<updater::UpdateInfo> {
    let st = update_state_snapshot();
    st.available.filter(|info| info.importance != updater::UpdateImportance::Hotfix)
}

pub fn trigger_update_check(allow_auto_stage: bool) {
    {
        let Ok(mut st) = update_state_lock().lock() else {
            return;
        };
        if st.checking {
            return;
        }
        st.checking = true;
        st.last_status = "Checking github.com/99f9/leetcord...".into();
        st.stage_error = None;
    }

    std::thread::spawn(move || {
        let res = updater::check_for_update();
        let now_str = config::local_time_hms();
        let mut auto_stage_target: Option<updater::UpdateInfo> = None;

        if let Ok(mut st) = update_state_lock().lock() {
            st.checking = false;
            st.last_checked = now_str;
            let dir = dll_dir();
            st.staged_version = updater::staged_update_version(&dir)
                .or_else(|| updater::applied_update_version(&dir, updater::APP_VERSION));

            match res {
                updater::UpdateCheckResult::UpdateAvailable(info) => {
                    let note = info
                        .message
                        .as_deref()
                        .map(|m| format!(" | note: {m}"))
                        .unwrap_or_default();
                    match info.importance {
                        updater::UpdateImportance::Hotfix => {
                            log_line(&format!(
                                "Update available [HOTFIX - silent in UI]: {} -> {} ({}){note}",
                                info.current_version, info.latest_version, info.release_url
                            ));
                            st.last_status = format!(
                                "Hotfix {} available (optional)",
                                info.latest_version
                            );
                        }
                        updater::UpdateImportance::Critical => {
                            CRITICAL_UPDATE_LOCK.store(true, Ordering::Release);
                            plugins::stereo::trigger_live_reapply();
                            log_line(&format!(
                                "CRITICAL UPDATE REQUIRED: {} -> {} ({}){note}",
                                info.current_version, info.latest_version, info.release_url
                            ));
                            st.last_status = format!(
                                "Critical update {} required",
                                info.latest_version
                            );
                        }
                        updater::UpdateImportance::Recommended => {
                            log_line(&format!(
                                "Update available [RECOMMENDED]: {} -> {} ({}){note}",
                                info.current_version, info.latest_version, info.release_url
                            ));
                            st.last_status = format!(
                                "Update {} available",
                                info.latest_version
                            );
                        }
                    }

                    let already_staged = st.staged_version.as_deref() == Some(info.latest_version.as_str());
                    if already_staged {
                        st.last_status = format!(
                            "Staged {} — ready to restart & apply!",
                            info.latest_version
                        );
                    } else if allow_auto_stage && config::get().auto_update {
                        auto_stage_target = Some(info.clone());
                    }
                    st.available = Some(info);
                }
                updater::UpdateCheckResult::UpToDate => {
                    log_line(&format!("Update check: up to date (v{})", updater::APP_VERSION));
                    st.available = None;
                    st.last_status = format!("Up to date (v{})", updater::APP_VERSION);
                }
                updater::UpdateCheckResult::NoReleaseYet => {
                    log_line("Update check: no published GitHub release found yet on 99f9/leetcord.");
                    st.available = None;
                    st.last_status = format!("No published GitHub release yet (dev v{})", updater::APP_VERSION);
                }
                updater::UpdateCheckResult::Error(e) => {
                    log_line(&format!("Update check skipped: {e}"));
                    st.last_status = format!("Check failed: {e}");
                }
            }
        }

        update_toast::sync_with_update_state();

        if let Some(info) = auto_stage_target {
            run_stage_update_sync(info);
        }
    });
}

fn run_stage_update_sync(info: updater::UpdateInfo) {
    let latest_ver = info.latest_version.clone();
    {
        let Ok(mut st) = update_state_lock().lock() else {
            return;
        };
        if st.staging {
            return;
        }
        st.staging = true;
        st.stage_error = None;
        st.last_status = format!("Downloading {latest_ver}...");
    }
    let src_label = info
        .dll_download_url
        .as_deref()
        .or(info.zip_download_url.as_deref())
        .unwrap_or(&info.release_url);
    log_line(&format!("Auto-updater: downloading {latest_ver} ({src_label})"));
    let dir = dll_dir();
    let res = updater::stage_update_assets(
        info.exe_download_url.as_deref(),
        info.dll_download_url.as_deref(),
        info.zip_download_url.as_deref(),
        &latest_ver,
        &dir,
    );
    if let Ok(mut st) = update_state_lock().lock() {
        st.staging = false;
        match res {
            Ok(_) => {
                st.staged_version = Some(latest_ver.clone());
                st.last_status = format!("Staged {latest_ver} — ready to restart & apply!");
                log_line(&format!("Auto-updater: staged {latest_ver} into pending_update/"));
            }
            Err(e) => {
                st.stage_error = Some(e.clone());
                st.last_status = format!("Auto-update download failed: {e}");
                log_line(&format!("Auto-updater error: {e}"));
            }
        }
    }
    update_toast::sync_with_update_state();
}

pub fn trigger_download_and_stage() {
    let info = match update_state_snapshot().available {
        Some(i) => i,
        None => return,
    };
    std::thread::spawn(move || {
        run_stage_update_sync(info);
    });
}

pub fn trigger_apply_and_restart() -> Result<(), String> {
    updater::apply_staged_update_and_restart(&dll_dir(), current_pid())
}

static STAFF_CATEGORY_ENTRY_VA: AtomicUsize = AtomicUsize::new(0);
static INJECTED_SECTION_ID: AtomicU8 = AtomicU8::new(0x17);
static SECTION_ID_OFFSET: AtomicU32 = AtomicU32::new(0x61f);
static SECTION_MAIN_ENV_ABI: AtomicBool = AtomicBool::new(false);
static SHARED_STRING_FROM_ADDR: AtomicUsize = AtomicUsize::new(0);

static ORIG_SECTION_VISIBLE_PRED: AtomicUsize = AtomicUsize::new(0);
static ORIG_CATEGORY_HEADER_RENDER: AtomicUsize = AtomicUsize::new(0);
static ORIG_SECTION_TITLE: AtomicUsize = AtomicUsize::new(0);
static ORIG_SECTION_MAIN: AtomicUsize = AtomicUsize::new(0);
static ORIG_TRY_REDIRECT_SECTION: AtomicUsize = AtomicUsize::new(0);
static ORIG_SYNC_SECTION_PANEL: AtomicUsize = AtomicUsize::new(0);
static ORIG_PANEL_FOR_SECTION: AtomicUsize = AtomicUsize::new(0);
static ORIG_V2_SECTION_CONTAINS_KEY: AtomicUsize = AtomicUsize::new(0);
static ORIG_CANONICAL_SECTION: AtomicUsize = AtomicUsize::new(0);
static ORIG_PARENT_SECTION: AtomicUsize = AtomicUsize::new(0);
static ORIG_USER_SETTINGS_DROP: AtomicUsize = AtomicUsize::new(0);
static LAST_LOGGED_TAB: AtomicU32 = AtomicU32::new(u32::MAX);

static LOG_PATH: OnceLock<Mutex<PathBuf>> = OnceLock::new();

type SharedStringFromFn =
    unsafe extern "C" fn(out: *mut u8, ptr: *const u8, len: usize) -> *mut u8;

type SectionVisiblePredFn =
    unsafe extern "C" fn(ctx: *const u8, section_id_ptr: *const u8) -> u8;
type CategoryHeaderRenderFn =
    unsafe extern "C" fn(out: *mut u8, cat_entry: *const u8) -> *mut u8;
type SectionTitleFn = unsafe extern "C" fn(out: *mut u8, section_id: u8) -> *mut u8;
type SectionMainFn = unsafe extern "C" fn(
    out: *mut u8,
    user_settings: *const u8,
    a3: *const u8,
    a4: *const u8,
    a5: *const u8,
    a6: *mut u8,
) -> *mut u8;
type TryRedirectSectionFn =
    unsafe extern "C" fn(user_settings: *mut u8, section_id: u8, cx: *mut u8) -> u8;
type SyncSectionPanelFn = unsafe extern "C" fn(user_settings: *mut u8, cx: *mut u8);
type PanelForSectionFn = unsafe extern "C" fn(
    out: *mut u8,
    user_settings: *const u8,
    section_id: u8,
    a4: *const u8,
    a5: *const u8,
) -> *mut u8;
type V2SectionContainsKeyFn =
    unsafe extern "C" fn(map: *const u8, section_id_ptr: *const u8) -> u8;
type CanonicalSectionFn = unsafe extern "C" fn(section_id: u8) -> u8;
type UserSettingsDropFn = unsafe extern "C" fn(rc_ptr: *mut u8);

// ============================================================================
// Detours
// ============================================================================

unsafe extern "C" fn hook_section_visible_pred(ctx: *const u8, section_id_ptr: *const u8) -> u8 {
    if !section_id_ptr.is_null() && leetcord_tab_for_section_id(*section_id_ptr).is_some() {
        return 1;
    }
    let orig: SectionVisiblePredFn =
        std::mem::transmute(ORIG_SECTION_VISIBLE_PRED.load(Ordering::Acquire));
    orig(ctx, section_id_ptr)
}

unsafe extern "C" fn hook_category_header_render(
    out: *mut u8,
    cat_entry: *const u8,
) -> *mut u8 {
    let staff_va = STAFF_CATEGORY_ENTRY_VA.load(Ordering::Relaxed);
    if staff_va != 0 && (cat_entry as usize) == staff_va {
        let ss_from: SharedStringFromFn =
            std::mem::transmute(SHARED_STRING_FROM_ADDR.load(Ordering::Acquire));
        ss_from(
            out.add(8),
            CUSTOM_CATEGORY_NAME.as_ptr(),
            CUSTOM_CATEGORY_NAME.len(),
        );
        *(out as *mut u32) = 2;
        return out;
    }
    let orig: CategoryHeaderRenderFn =
        std::mem::transmute(ORIG_CATEGORY_HEADER_RENDER.load(Ordering::Acquire));
    orig(out, cat_entry)
}

unsafe extern "C" fn hook_section_title(out: *mut u8, section_id: u8) -> *mut u8 {
    if let Some(tab_idx) = leetcord_tab_for_section_id(section_id) {
        let name = TAB_TITLES[tab_idx];
        let ss_from: SharedStringFromFn =
            std::mem::transmute(SHARED_STRING_FROM_ADDR.load(Ordering::Acquire));
        ss_from(out, name.as_ptr(), name.len());
        return out;
    }
    let orig: SectionTitleFn = std::mem::transmute(ORIG_SECTION_TITLE.load(Ordering::Acquire));
    orig(out, section_id)
}

unsafe extern "C" fn hook_section_main(
    out: *mut u8,
    a2: *const u8,
    a3: *const u8,
    a4: *const u8,
    a5: *const u8,
    a6: *mut u8,
) -> *mut u8 {
    let (user_settings, cx) = if SECTION_MAIN_ENV_ABI.load(Ordering::Relaxed) {
        // Canary 2.0.102020+ profiling-closure ABI: `(out, span_id, env)`
        // where `env[0] = user_settings` and `env[4] = cx`.
        if a3.is_null() {
            let orig: SectionMainFn = std::mem::transmute(ORIG_SECTION_MAIN.load(Ordering::Acquire));
            return orig(out, a2, a3, a4, a5, a6);
        }
        let env = a3 as *const usize;
        (*env.add(0) as *const u8, *env.add(4) as *mut u8)
    } else {
        (a2, a6)
    };

    // Capture Context<UserSettings> (app + entity_id) for instant GPUI re-renders
    gpui::capture_user_settings_ctx(cx);
    USER_SETTINGS_PTR.store(user_settings as usize, Ordering::Release);

    if !user_settings.is_null() {
        let off = SECTION_ID_OFFSET.load(Ordering::Relaxed) as usize;
        let active_sec = *user_settings.add(off);
        if let Some(tab_idx) = leetcord_tab_for_section_id(active_sec) {
            if LAST_LOGGED_TAB.swap(tab_idx as u32, Ordering::Relaxed) != tab_idx as u32 {
                log_line(&format!(
                    "Rendering native GPUI [Leetcord -> {}] tab",
                    String::from_utf8_lossy(TAB_TITLES[tab_idx])
                ));
            }
            plugin_hub::set_active(true);
            return plugin_hub::render_native_tab(out, tab_idx);
        } else if plugin_hub::is_active() {
            LAST_LOGGED_TAB.store(u32::MAX, Ordering::Relaxed);
            plugin_hub::set_active(false);
        }
    }

    let orig: SectionMainFn = std::mem::transmute(ORIG_SECTION_MAIN.load(Ordering::Acquire));
    orig(out, a2, a3, a4, a5, a6)
}

/// Prevents Discord's `try_redirect_section` from redirecting our 3 reused legacy IDs
/// (`0x04`/`0x05`/`0x06`) to Account sub-tabs (returns `2` = not redirected -> select directly).
unsafe extern "C" fn hook_try_redirect_section(
    user_settings: *mut u8,
    section_id: u8,
    cx: *mut u8,
) -> u8 {
    if leetcord_tab_for_section_id(section_id).is_some() {
        return 2;
    }
    let orig: TryRedirectSectionFn =
        std::mem::transmute(ORIG_TRY_REDIRECT_SECTION.load(Ordering::Acquire));
    orig(user_settings, section_id, cx)
}

/// Blocks `UserSettings::sync_section_panel` from emitting `"sessions_panel"`,
/// `"account_mfa_nested_panel"`, or `"account_standing_panel"` navigation events for our
/// 6 Leetcord sidebar tabs (which otherwise asynchronously redirect to Account sub-tabs!).
unsafe extern "C" fn hook_sync_section_panel(user_settings: *mut u8, cx: *mut u8) {
    if !user_settings.is_null() {
        let off = SECTION_ID_OFFSET.load(Ordering::Relaxed) as usize;
        let active_sec = *user_settings.add(off);
        if leetcord_tab_for_section_id(active_sec).is_some() {
            return;
        }
    }
    let orig: SyncSectionPanelFn =
        std::mem::transmute(ORIG_SYNC_SECTION_PANEL.load(Ordering::Acquire));
    orig(user_settings, cx);
}

/// Prevents Phoenix 2.0's declarative panel system (`panel_for_section`) from hijacking our
/// 5 Leetcord tabs (`Plugins` -> Experiments, `Backup & Restore` -> Logged-in Devices,
/// `Updater` -> MFA / Security Keys, etc.) by forcing the native `None` fast-path (`0xFF`).
unsafe extern "C" fn hook_panel_for_section(
    out: *mut u8,
    user_settings: *const u8,
    section_id: u8,
    a4: *const u8,
    a5: *const u8,
) -> *mut u8 {
    let orig: PanelForSectionFn =
        std::mem::transmute(ORIG_PANEL_FOR_SECTION.load(Ordering::Acquire));
    if leetcord_tab_for_section_id(section_id).is_some() {
        return orig(out, user_settings, 0xFF, a4, a5);
    }
    orig(out, user_settings, section_id, a4, a5)
}

/// Prevents Phoenix 2.0.101989+'s unified SettingsHost v2 section registry from intercepting
/// our 5 Leetcord tabs (Experiments `0x16`, Devices `0x04`, MFA `0x05`, etc.) so the host
/// drops any cached v2 panel and routes straight to `host::section::main`.
unsafe extern "C" fn hook_v2_section_contains_key(
    map: *const u8,
    section_id_ptr: *const u8,
) -> u8 {
    if !section_id_ptr.is_null() && leetcord_tab_for_section_id(*section_id_ptr).is_some() {
        return 0;
    }
    let orig: V2SectionContainsKeyFn =
        std::mem::transmute(ORIG_V2_SECTION_CONTAINS_KEY.load(Ordering::Acquire));
    orig(map, section_id_ptr)
}

/// Detour fallback for `SettingsSection::canonical_section` if a future LLVM codegen change
/// makes the 6-byte in-place bitmask patch inapplicable.
unsafe extern "C" fn hook_canonical_section(section_id: u8) -> u8 {
    if leetcord_tab_for_section_id(section_id).is_some() {
        return section_id;
    }
    let orig: CanonicalSectionFn =
        std::mem::transmute(ORIG_CANONICAL_SECTION.load(Ordering::Acquire));
    orig(section_id)
}

/// Detour fallback for `SettingsSection::parent_section` if a future LLVM codegen change
/// makes the 6-byte in-place bitmask patch inapplicable.
unsafe extern "C" fn hook_parent_section(section_id: u8) -> u8 {
    if leetcord_tab_for_section_id(section_id).is_some() {
        return 0;
    }
    let orig: CanonicalSectionFn =
        std::mem::transmute(ORIG_PARENT_SECTION.load(Ordering::Acquire));
    orig(section_id)
}

unsafe extern "C" fn hook_user_settings_drop(rc_ptr: *mut u8) {
    USER_SETTINGS_PTR.store(0, Ordering::Release);
    if plugin_hub::is_active() {
        plugin_hub::set_active(false);
    }
    let orig: UserSettingsDropFn =
        std::mem::transmute(ORIG_USER_SETTINGS_DROP.load(Ordering::Acquire));
    orig(rc_ptr);
}

// ============================================================================
// Live Auto-Offset Rescan (triggered from inside the native Plugin Hub UI)
// ============================================================================

pub fn trigger_live_offset_rescan() {
    let exe_path = module_file_path(0);
    let ver = offsets::read_file_version(&exe_path);
    let cache_path = dll_dir().join("leetcord_offsets.json");
    // Read the clean unhooked PE from disk so active detours never interfere with signature scans!
    let disk_bytes = std::fs::read(&exe_path).ok();
    let pe_opt = disk_bytes.as_deref().and_then(PeView::from_disk_bytes);
    if let Some(pe) = pe_opt {
        match offsets::resolve_offsets(&pe, &ver, Some(&cache_path), false, true) {
            Ok(found) => {
                log_line(&format!(
                    "Live Re-scan complete: v{} ({}/{} offsets in {}ms)",
                    found.version,
                    found.resolved_count(),
                    SettingsOffsets::TOTAL_COUNT,
                    found.scan_ms,
                ));
                plugin_hub::set_offsets(found);
            }
            Err(e) => {
                log_line(&format!("Live Re-scan failed: {e}"));
            }
        }
    }
}

// ============================================================================
// Initialization
// ============================================================================

fn init_hooks() {
    if INITIALIZED.swap(true, Ordering::SeqCst) {
        return;
    }

    let dir = dll_dir();
    let log_file = dir.join("leetcord.log");
    if let Ok(meta) = std::fs::metadata(&log_file) {
        if meta.len() > 512 * 1024 {
            let _ = std::fs::write(&log_file, b"");
        }
    }
    let _ = LOG_PATH.set(Mutex::new(log_file));
    let cfg = config::init(dir.join("leetcord_config.ini"));

    log_line(&format!(
        "=== leetcord_hook v{} initialized (by 99f9) ===",
        updater::APP_VERSION
    ));

    unsafe {
        let base = GetModuleHandleW(ptr::null()) as usize;
        if base == 0 {
            log_line("ERROR: GetModuleHandleW(NULL) returned 0");
            return;
        }

        let Some(pe) = PeView::from_loaded_module(base) else {
            log_line("ERROR: failed to parse live Discord.exe PE headers");
            return;
        };

        // Install Custom DNS, Proxy & Platform Spoofer FIRST (<20ms) so startup DNS, HTTP,
        // Gateway connections, and `SuperProperties::serialize` / `IDENTIFY` are active immediately.
        plugins::custom_dns::init();
        plugins::proxy::init(base, &pe);
        plugins::platform_spoofer::init(base, &pe);
        plugins::stereo_screenshare::sync_config(&cfg);
        plugins::better_screenshare::sync_config(&cfg);

        if cfg.check_updates_on_start {
            trigger_update_check(true);
        }

        let exe_path = module_file_path(0);
        let version = offsets::read_file_version(&exe_path);
        let _ = HOST_INFO.set((version.clone(), exe_path.to_string_lossy().into_owned()));
        let cache_path = dir.join("leetcord_offsets.json");

        log_line(&format!(
            "Host {} v{} @ base=0x{:x} (.text=0x{:x}B .rdata=0x{:x}B)",
            exe_path.display(),
            version,
            base,
            pe.text.len(),
            pe.rdata.len()
        ));

        let settings_off =
            match offsets::resolve_offsets(&pe, &version, Some(&cache_path), true, false) {
                Ok(o) => {
                    log_line(&format!(
                        "Offsets resolved via [{}] in {}ms (version={}, {}/{}):",
                        o.source.display_label(),
                        o.scan_ms,
                        o.version,
                        o.resolved_count(),
                        SettingsOffsets::TOTAL_COUNT
                    ));
                    log_line(&format!(
                        "  settings: cat_table=0x{:x} pred=0x{:x} hdr=0x{:x} title=0x{:x} sec=0x{:x} (+0x{:x})",
                        o.category_table_rva,
                        o.section_visible_pred_rva,
                        o.category_header_render_rva,
                        o.section_title_rva,
                        o.section_main_rva,
                        o.section_id_offset
                    ));
                    log_line(&format!(
                        "  gpui/mana: div=0x{:x} into_any=0x{:x} push_any=0x{:x} style=0x{:x} text=0x{:x} btn=0x{:x} (v=+0x{:x},s=+0x{:x},clk=+0x{:x}) notify=0x{:x}",
                        o.gpui_div_rva,
                        o.div_into_any_rva,
                        o.div_push_any_rva,
                        o.div_style_rva,
                        o.mana_text_new_rva,
                        o.mana_button_new_rva,
                        o.mana_button_variant_off,
                        o.mana_button_size_off,
                        o.mana_button_on_click_off,
                        o.app_notify_rva
                    ));
                    gpui::init(base, &o);
                    plugin_hub::init();
                    plugin_hub::set_offsets(o.clone());
                    Some(o)
                }
                Err(e) => {
                    log_line(&format!(
                        "WARN: Settings/GPUI Auto-Offset Finder failed ({e}) — continuing with built-in plugins!"
                    ));
                    None
                }
            };

        // Always initialize built-in native plugins even if a future Discord update shifts Settings offsets.
        plugins::stereo::init(base, &pe, &cfg);
        plugins::msglog::init(base, &pe, dir.join("leetcord_msglog_store.txt"));
        plugins::silent_typing::init(base, &pe);
        plugins::no_telemetry::init(base, &pe);
        plugins::fake_mute_deafen::init(base, &pe);
        plugins::silent_call::init(base, &pe);
        plugins::follow_user::init(base, &pe);
        native_menu::init(base, &pe);
        plugins::ext_loader::init(base);

        let Some(off) = settings_off else {
            return;
        };

        let staff_va =
            base + off.category_table_rva as usize + (off.staff_category_index as usize) * 0x40;
        STAFF_CATEGORY_ENTRY_VA.store(staff_va, Ordering::Release);
        INJECTED_SECTION_ID.store(off.injected_section_id, Ordering::Release);
        SECTION_ID_OFFSET.store(off.section_id_offset, Ordering::Release);
        SECTION_MAIN_ENV_ABI.store(off.section_main_env_abi, Ordering::Release);
        SHARED_STRING_FROM_ADDR.store(base + off.shared_string_from_rva as usize, Ordering::Release);

        // Expand `category_table[staff_idx]`'s `(ptr, len)` slice in RAM to expose all 5 native
        // Leetcord tabs directly in Discord Phoenix's left sidebar:
        //   Home, Plugins, Changelog, Backup & Restore, Updater
        let orig_slice_ptr = ptr::read_unaligned((staff_va + 0x30) as *const *const u8);
        let orig_slice_len = ptr::read_unaligned((staff_va + 0x38) as *const usize);
        let (s0, s1, s2) = if !orig_slice_ptr.is_null() && orig_slice_len >= 3 {
            (*orig_slice_ptr, *orig_slice_ptr.add(1), *orig_slice_ptr.add(2))
        } else {
            let sid = off.injected_section_id;
            (sid.saturating_sub(2), sid.saturating_sub(1), sid)
        };
        LEETCORD_SIDEBAR_SECTIONS = [s2, s0, s1, 0x04, 0x05];

        let mut old_prot = 0u32;
        if VirtualProtect(
            (staff_va + 0x30) as *mut c_void,
            16,
            0x04, // PAGE_READWRITE
            &mut old_prot,
        ) != 0
        {
            ptr::write_unaligned(
                (staff_va + 0x30) as *mut usize,
                ptr::addr_of!(LEETCORD_SIDEBAR_SECTIONS) as usize,
            );
            ptr::write_unaligned((staff_va + 0x38) as *mut usize, LEETCORD_TAB_COUNT);
            let mut tmp = 0u32;
            VirtualProtect((staff_va + 0x30) as *mut c_void, 16, old_prot, &mut tmp);
            SIDEBAR_PATCHED_COUNT.store(LEETCORD_TAB_COUNT as u32, Ordering::Release);
            log_line(&format!(
                "Expanded [Leetcord] sidebar category to 5 native tabs: [0x{:02x}, 0x{:02x}, 0x{:02x}, 0x04, 0x05]",
                s2, s0, s1
            ));
        } else {
            // Safe fallback: single tab using `s2`
            SIDEBAR_PATCHED_COUNT.store(1, Ordering::Release);
            log_line("WARN: VirtualProtect on staff category slice failed; using single tab fallback");
        }

        // Patch `SettingsSection::canonical_section` and `SettingsSection::parent_section`
        // in RAM so `0x04`/`0x05`/`0x06` are treated as independent top-level sections instead of
        // Account sub-tabs (`(cl & 0x1c) == 4` -> `cl == 7`), with an automatic detour fallback
        // if a future build compiles the predicate differently.
        unsafe fn patch_account_subtab_mask(addr: usize, label: &str) -> bool {
            const ORIG: [u8; 6] = [0x80, 0xE1, 0x1C, 0x80, 0xF9, 0x04]; // and cl, 0x1c; cmp cl, 4
            const PATCH: [u8; 6] = [0x80, 0xF9, 0x07, 0x90, 0x90, 0x90]; // cmp cl, 7; nop; nop; nop
            let cur = std::slice::from_raw_parts(addr as *const u8, 6);
            if cur == PATCH {
                return true;
            }
            if cur != ORIG {
                return false;
            }
            let mut old_p = 0u32;
            if VirtualProtect(addr as *mut c_void, 6, 0x40 /* PAGE_EXECUTE_READWRITE */, &mut old_p) != 0 {
                ptr::copy_nonoverlapping(PATCH.as_ptr(), addr as *mut u8, 6);
                let mut tmp = 0u32;
                VirtualProtect(addr as *mut c_void, 6, old_p, &mut tmp);
                FlushInstructionCache(GetCurrentProcess(), addr as *const c_void, 6);
                log_line(&format!(
                    "Patched {label} @ 0x{addr:x} (detached 0x04/0x05/0x06 from Account)"
                ));
                true
            } else {
                log_line(&format!("WARN: VirtualProtect failed for {label} @ 0x{addr:x}"));
                false
            }
        }
        if off.canonical_section_rva != 0 {
            let fn_addr = base + off.canonical_section_rva as usize;
            // `canonical_section` begins with `0F B6 D1` (3B), followed by `80 E1 1C 80 F9 04`
            if !patch_account_subtab_mask(fn_addr + 3, "SettingsSection::canonical_section") {
                match detour::install_hook(fn_addr, hook_canonical_section as *const () as usize) {
                    Ok(h) => {
                        ORIG_CANONICAL_SECTION.store(h.trampoline, Ordering::Release);
                        log_line(&format!(
                            "Hooked SettingsSection::canonical_section fallback @ 0x{fn_addr:x} (stolen={}B)",
                            h.stolen_len
                        ));
                    }
                    Err(e) => log_line(&format!(
                        "WARN: SettingsSection::canonical_section patch+detour fallback failed: {e}"
                    )),
                }
            }
        }
        if off.parent_section_rva != 0 {
            let fn_addr = base + off.parent_section_rva as usize;
            if !patch_account_subtab_mask(fn_addr, "SettingsSection::parent_section") {
                match detour::install_hook(fn_addr, hook_parent_section as *const () as usize) {
                    Ok(h) => {
                        ORIG_PARENT_SECTION.store(h.trampoline, Ordering::Release);
                        log_line(&format!(
                            "Hooked SettingsSection::parent_section fallback @ 0x{fn_addr:x} (stolen={}B)",
                            h.stolen_len
                        ));
                    }
                    Err(e) => log_line(&format!(
                        "WARN: SettingsSection::parent_section patch+detour fallback failed: {e}"
                    )),
                }
            }
        }

        let mut active = 0usize;
        let mut total = 4usize;
        if off.try_redirect_section_rva != 0 {
            total += 1;
        }
        if off.sync_section_panel_rva != 0 {
            total += 1;
        }
        if off.panel_for_section_rva != 0 {
            total += 1;
        }
        if off.v2_section_contains_key_rva != 0 {
            total += 1;
        }
        if off.user_settings_drop_rva != 0 {
            total += 1;
        }

        match detour::install_hook(
            base + off.section_visible_pred_rva as usize,
            hook_section_visible_pred as *const () as usize,
        ) {
            Ok(h) => {
                ORIG_SECTION_VISIBLE_PRED.store(h.trampoline, Ordering::Release);
                active += 1;
                log_line(&format!(
                    "Hooked section_visible_pred @ 0x{:x} (stolen={}B)",
                    base + off.section_visible_pred_rva as usize,
                    h.stolen_len
                ));
            }
            Err(e) => log_line(&format!("ERROR hooking section_visible_pred: {e}")),
        }

        match detour::install_hook(
            base + off.category_header_render_rva as usize,
            hook_category_header_render as *const () as usize,
        ) {
            Ok(h) => {
                ORIG_CATEGORY_HEADER_RENDER.store(h.trampoline, Ordering::Release);
                active += 1;
                log_line(&format!(
                    "Hooked category_header_render @ 0x{:x} (stolen={}B)",
                    base + off.category_header_render_rva as usize,
                    h.stolen_len
                ));
            }
            Err(e) => log_line(&format!("ERROR hooking category_header_render: {e}")),
        }

        match detour::install_hook(
            base + off.section_title_rva as usize,
            hook_section_title as *const () as usize,
        ) {
            Ok(h) => {
                ORIG_SECTION_TITLE.store(h.trampoline, Ordering::Release);
                active += 1;
                log_line(&format!(
                    "Hooked SettingsSection::title @ 0x{:x} (stolen={}B, RIP-LEA relocated)",
                    base + off.section_title_rva as usize,
                    h.stolen_len
                ));
            }
            Err(e) => log_line(&format!("ERROR hooking SettingsSection::title: {e}")),
        }

        match detour::install_hook(
            base + off.section_main_rva as usize,
            hook_section_main as *const () as usize,
        ) {
            Ok(h) => {
                ORIG_SECTION_MAIN.store(h.trampoline, Ordering::Release);
                active += 1;
                log_line(&format!(
                    "Hooked host::section::main @ 0x{:x} (stolen={}B, env_abi={})",
                    base + off.section_main_rva as usize,
                    h.stolen_len,
                    off.section_main_env_abi
                ));
            }
            Err(e) => log_line(&format!("ERROR hooking host::section::main: {e}")),
        }

        if off.try_redirect_section_rva != 0 {
            match detour::install_hook(
                base + off.try_redirect_section_rva as usize,
                hook_try_redirect_section as *const () as usize,
            ) {
                Ok(h) => {
                    ORIG_TRY_REDIRECT_SECTION.store(h.trampoline, Ordering::Release);
                    active += 1;
                    log_line(&format!(
                        "Hooked try_redirect_section @ 0x{:x} (stolen={}B)",
                        base + off.try_redirect_section_rva as usize,
                        h.stolen_len
                    ));
                }
                Err(e) => log_line(&format!("ERROR hooking try_redirect_section: {e}")),
            }
        }

        if off.sync_section_panel_rva != 0 {
            match detour::install_hook(
                base + off.sync_section_panel_rva as usize,
                hook_sync_section_panel as *const () as usize,
            ) {
                Ok(h) => {
                    ORIG_SYNC_SECTION_PANEL.store(h.trampoline, Ordering::Release);
                    active += 1;
                    log_line(&format!(
                        "Hooked sync_section_panel @ 0x{:x} (stolen={}B)",
                        base + off.sync_section_panel_rva as usize,
                        h.stolen_len
                    ));
                }
                Err(e) => log_line(&format!("ERROR hooking sync_section_panel: {e}")),
            }
        }

        if off.panel_for_section_rva != 0 {
            match detour::install_hook(
                base + off.panel_for_section_rva as usize,
                hook_panel_for_section as *const () as usize,
            ) {
                Ok(h) => {
                    ORIG_PANEL_FOR_SECTION.store(h.trampoline, Ordering::Release);
                    active += 1;
                    log_line(&format!(
                        "Hooked panel_for_section @ 0x{:x} (stolen={}B)",
                        base + off.panel_for_section_rva as usize,
                        h.stolen_len
                    ));
                }
                Err(e) => log_line(&format!("ERROR hooking panel_for_section: {e}")),
            }
        }

        if off.v2_section_contains_key_rva != 0 {
            match detour::install_hook(
                base + off.v2_section_contains_key_rva as usize,
                hook_v2_section_contains_key as *const () as usize,
            ) {
                Ok(h) => {
                    ORIG_V2_SECTION_CONTAINS_KEY.store(h.trampoline, Ordering::Release);
                    active += 1;
                    log_line(&format!(
                        "Hooked v2_section_contains_key @ 0x{:x} (stolen={}B)",
                        base + off.v2_section_contains_key_rva as usize,
                        h.stolen_len
                    ));
                }
                Err(e) => log_line(&format!("ERROR hooking v2_section_contains_key: {e}")),
            }
        }

        if off.user_settings_drop_rva != 0 {
            match detour::install_hook(
                base + off.user_settings_drop_rva as usize,
                hook_user_settings_drop as *const () as usize,
            ) {
                Ok(h) => {
                    ORIG_USER_SETTINGS_DROP.store(h.trampoline, Ordering::Release);
                    active += 1;
                    log_line(&format!(
                        "Hooked UserSettings::drop_slow @ 0x{:x} (stolen={}B)",
                        base + off.user_settings_drop_rva as usize,
                        h.stolen_len
                    ));
                }
                Err(e) => log_line(&format!("WARN hooking UserSettings::drop_slow: {e}")),
            }
        }

        SETTINGS_HOOKS_ACTIVE.store(active as u32, Ordering::Release);
        SETTINGS_HOOKS_TOTAL.store(total as u32, Ordering::Release);
        log_line(&format!(
            "Ready: {active}/{total} hooks active! Open Discord Settings -> [Leetcord] (Home / Plugins / Changelog / Backup & Restore / Updater)."
        ));
    }
}

// ============================================================================
// DllMain & Helpers
// ============================================================================

#[no_mangle]
pub extern "system" fn DllMain(
    h_module: isize,
    ul_reason_for_call: u32,
    _lp_reserved: *mut c_void,
) -> i32 {
    match ul_reason_for_call {
        1 => {
            DLL_MODULE.store(h_module as usize, Ordering::Release);
            unsafe {
                DisableThreadLibraryCalls(h_module);
            }
            std::thread::spawn(|| {
                init_hooks();
            });
        }
        0 => {
            SHUTDOWN_REQUESTED.store(true, Ordering::Release);
        }
        _ => {}
    }
    1
}

pub fn dll_dir() -> PathBuf {
    let h = DLL_MODULE.load(Ordering::Acquire) as isize;
    let p = module_file_path(h);
    p.parent().map(|d| d.to_path_buf()).unwrap_or_else(|| PathBuf::from("."))
}

fn module_file_path(h_mod: isize) -> PathBuf {
    let mut buf = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(h_mod, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len == 0 {
        return PathBuf::new();
    }
    PathBuf::from(String::from_utf16_lossy(&buf[..len]))
}

pub fn log_line(msg: &str) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let pid = unsafe { GetCurrentProcessId() };
    let line = format!("[{ts}][pid={pid}] {msg}\n");
    if let Some(m) = LOG_PATH.get() {
        if let Ok(p) = m.lock() {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&*p) {
                let _ = f.write_all(line.as_bytes());
            }
        }
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn GetModuleFileNameW(h_mod: isize, buf: *mut u16, size: u32) -> u32;
    fn DisableThreadLibraryCalls(h_mod: isize) -> i32;
    fn GetCurrentProcess() -> isize;
    fn GetCurrentProcessId() -> u32;
    fn FlushInstructionCache(process: isize, base: *const c_void, size: usize) -> i32;
    fn VirtualProtect(
        addr: *mut c_void,
        size: usize,
        new_protect: u32,
        old_protect: *mut u32,
    ) -> i32;
}
