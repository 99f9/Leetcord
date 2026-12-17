//! Leetcord Built-in Plugin: Platform Spoofer
//!
//! Spoofs your reported Discord platform (`Desktop`, `Web`, `Android`, `iOS`, `Xbox`,
//! `PlayStation`, `VR`) **in real time without restarting Discord Phoenix**:
//!
//!   1. **Startup & HTTP `SuperProperties::serialize`**:
//!      Spoofs `os` and `browser` on startup and outgoing `X-Super-Properties` headers
//!      (also serves as the fallback on Legacy Beta 0.1).
//!   2. **Native Live Reconnect (`Client::reconnect_gateway`, `cmd = 7`)**:
//!      Calls Discord Phoenix's own 1-arg `Client::reconnect_gateway(&Client)` so the
//!      Gateway transport cleanly closes the old WebSocket and redials immediately with
//!      `0ms` backoff and zero `4005` error.
//!   3. **Fresh `OP 2 IDENTIFY` instead of `OP 6 RESUME`**:
//!      Hooks `GatewaySession::build_resume_or_identify(out, session, now_ms)` and, when a
//!      live platform switch is armed, temporarily masks `session.session_id` to `Option::None`
//!      (`usize::MAX`) so Discord's `OP 10 HELLO` handler tail-calls `build_identify_frame`
//!      once on the fresh socket (then restores `session_id` immediately so nothing leaks).
//!   4. **In-Place `OP 2 IDENTIFY` Property Rewrite**:
//!      Hooks `GatewaySession::build_identify_frame(out, session)` to rewrite `"os"` and
//!      `"browser"` inside `"properties":{...}` using `fmt::format`'s existing `String`
//!      buffer capacity (zero allocator mismatch, zero leaks).
//!   5. **Fallback (`OP 7 RECONNECT`)**:
//!      If `Client::reconnect_gateway` is not available yet, falls back to injecting
//!      `{"op":7}` (`RECONNECT`) in `GatewaySession::handle_frame` paired with `FORCE_FRESH_IDENTIFY`.
//!
//! Zero hardcoded RVAs. Auto-resolves cleanly across Official Discord Phoenix 2.0
//! (Stable & Canary) and Legacy Beta 0.1.

use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config::{self, SpoofPlatform};
use crate::detour;
use crate::offsets::PeView;

type FnSuperPropsSerialize =
    unsafe extern "C" fn(out: *mut u8, props: *mut u8, serializer: *mut u8) -> *mut u8;

/// `GatewaySession::build_identify_frame(out: *mut u8, session: *mut u8) -> *mut u8`
type FnBuildIdentifyFrame = unsafe extern "C" fn(out: *mut u8, session: *mut u8) -> *mut u8;

/// `GatewaySession::build_resume_or_identify(out: *mut u8, session: *mut u8, now_ms: usize) -> *mut u8`
type FnBuildResumeOrIdentify =
    unsafe extern "C" fn(out: *mut u8, session: *mut u8, now_ms: usize) -> *mut u8;

/// `GatewaySession::handle_frame(out, session, input, meta, a5, a6) -> *mut u8`
type FnSessionHandleFrame = unsafe extern "C" fn(
    out: *mut u8,
    session: *mut u8,
    input: *const [usize; 2],
    meta: *const u8,
    a5: usize,
    a6: usize,
) -> *mut u8;

/// `Client::reconnect_gateway(client: &Client)` — sends `GatewayCommand` `cmd = 7` (live reconnect).
type FnClientReconnectGateway = unsafe extern "C" fn(client: *const usize);

const OP7_RECONNECT: &[u8] = b"{\"op\":7}";
const RECONNECT_COOLDOWN_MS: u64 = 1500;

static ORIG_SUPER_PROPS_SER: AtomicUsize = AtomicUsize::new(0);
static ORIG_BUILD_IDENTIFY: AtomicUsize = AtomicUsize::new(0);
static ORIG_BUILD_RESUME_OR_IDENTIFY: AtomicUsize = AtomicUsize::new(0);
static ORIG_HANDLE_FRAME: AtomicUsize = AtomicUsize::new(0);

static FN_CLIENT_RECONNECT_GW: AtomicUsize = AtomicUsize::new(0);

static OS_FIELD_OFF: AtomicU32 = AtomicU32::new(0x10);
static BROWSER_FIELD_OFF: AtomicU32 = AtomicU32::new(0x28);
static OUT_OP_OFF: AtomicU32 = AtomicU32::new(0x48);
static OUT_JSON_OFF: AtomicU32 = AtomicU32::new(0x50);
static SESSION_ENCODING_OFF: AtomicU32 = AtomicU32::new(0x1B2);
static SESSION_ID_OFF: AtomicU32 = AtomicU32::new(0x1C8);

static HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static HOOKS_TOTAL: AtomicU32 = AtomicU32::new(1);
static SPOOFED_COUNT: AtomicU64 = AtomicU64::new(0);
static IDENTIFY_SPOOFED_COUNT: AtomicU64 = AtomicU64::new(0);
static REIDENTIFY_COUNT: AtomicU64 = AtomicU64::new(0);

static FORCE_FRESH_IDENTIFY: AtomicBool = AtomicBool::new(false);
static PENDING_OP7_FALLBACK: AtomicBool = AtomicBool::new(false);
static RECONNECT_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static LAST_RECONNECT_MS: AtomicU64 = AtomicU64::new(0);
/// `0xFF` = none yet, otherwise index into `SpoofPlatform::ALL`.
static LAST_LIVE_PLATFORM: AtomicU8 = AtomicU8::new(0xFF);

#[derive(Clone, Copy, Debug)]
pub struct PlatformSpooferStats {
    pub hooks_active: u32,
    pub hooks_total: u32,
    pub spoofed_count: u64,
    pub identify_spoofed_count: u64,
    pub reidentify_count: u64,
    pub pending_reidentify: bool,
    pub instant_ready: bool,
    pub last_live_platform: Option<SpoofPlatform>,
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedPlatformSpoofer {
    pub super_props_ser_rva: Option<u32>,
    pub os_off: u32,
    pub browser_off: u32,
    pub build_identify_rva: Option<u32>,
    pub build_resume_or_identify_rva: Option<u32>,
    pub handle_frame_rva: Option<u32>,
    pub client_reconnect_gw_rva: Option<u32>,
    pub out_op_off: u32,
    pub out_json_off: u32,
    pub session_encoding_off: u32,
    pub session_id_off: u32,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn platform_index(p: SpoofPlatform) -> u8 {
    SpoofPlatform::ALL
        .iter()
        .position(|x| *x == p)
        .unwrap_or(0) as u8
}

pub fn stats_snapshot() -> PlatformSpooferStats {
    let idx = LAST_LIVE_PLATFORM.load(Ordering::Acquire);
    let instant_ready = ORIG_BUILD_IDENTIFY.load(Ordering::Acquire) != 0
        && ORIG_BUILD_RESUME_OR_IDENTIFY.load(Ordering::Acquire) != 0
        && FN_CLIENT_RECONNECT_GW.load(Ordering::Acquire) != 0;
    PlatformSpooferStats {
        hooks_active: HOOKS_ACTIVE.load(Ordering::Relaxed),
        hooks_total: HOOKS_TOTAL.load(Ordering::Relaxed),
        spoofed_count: SPOOFED_COUNT.load(Ordering::Relaxed),
        identify_spoofed_count: IDENTIFY_SPOOFED_COUNT.load(Ordering::Relaxed),
        reidentify_count: REIDENTIFY_COUNT.load(Ordering::Relaxed),
        pending_reidentify: FORCE_FRESH_IDENTIFY.load(Ordering::Acquire)
            || PENDING_OP7_FALLBACK.load(Ordering::Acquire),
        instant_ready,
        last_live_platform: SpoofPlatform::ALL.get(idx as usize).copied(),
    }
}

/// Returns `(optional_os_override, optional_browser_override)` for `SuperProperties::serialize`.
pub fn spoof_values(p: SpoofPlatform) -> (Option<&'static str>, Option<&'static str>) {
    match p {
        SpoofPlatform::Desktop => (None, None),
        SpoofPlatform::Web => (None, Some("Discord Web")),
        SpoofPlatform::Android => (None, Some("Discord Android")),
        SpoofPlatform::Ios => (None, Some("Discord iOS")),
        SpoofPlatform::Xbox => (None, Some("Discord Embedded")),
        SpoofPlatform::PlayStation => (None, Some("Discord Embedded")),
        SpoofPlatform::Vr => (Some("android"), Some("Discord VR")),
    }
}

/// Returns explicit `(os, browser)` values for live Gateway `OP 2 IDENTIFY` rewriting
/// so switching between any pair of platforms (including back to `Desktop` or from `VR`)
/// always produces a clean live transition without restarting Discord.
pub fn live_spoof_values(p: SpoofPlatform) -> (&'static str, &'static str) {
    match p {
        SpoofPlatform::Desktop => ("Windows", "Discord Client"),
        SpoofPlatform::Web => ("Windows", "Discord Web"),
        SpoofPlatform::Android => ("Windows", "Discord Android"),
        SpoofPlatform::Ios => ("Windows", "Discord iOS"),
        SpoofPlatform::Xbox => ("Windows", "Discord Embedded"),
        SpoofPlatform::PlayStation => ("Windows", "Discord Embedded"),
        SpoofPlatform::Vr => ("android", "Discord VR"),
    }
}

/// Triggers an **instant (~300ms)** live Gateway re-identify with zero restart:
///   - Primary path: calls Discord's own `Client::reconnect_gateway(&Client)` (`cmd = 7`),
///     with `FORCE_FRESH_IDENTIFY = true` so `OP 10 HELLO` sends a single clean `OP 2 IDENTIFY`.
///   - Fallback path: injects `{"op":7}` (`RECONNECT`) on the next incoming Gateway frame.
pub fn trigger_live_reidentify() -> bool {
    if ORIG_BUILD_IDENTIFY.load(Ordering::Acquire) == 0 {
        return false;
    }

    FORCE_FRESH_IDENTIFY.store(true, Ordering::Release);

    let reconn_va = FN_CLIENT_RECONNECT_GW.load(Ordering::Acquire);
    let has_resume_hook = ORIG_BUILD_RESUME_OR_IDENTIFY.load(Ordering::Acquire) != 0;
    let client_inner = crate::plugins::follow_user::client_arc_inner();

    if reconn_va != 0 && has_resume_hook && client_inner != 0 {
        if RECONNECT_IN_FLIGHT.swap(true, Ordering::AcqRel) {
            return true;
        }
        std::thread::spawn(move || {
            let now = now_ms();
            let last = LAST_RECONNECT_MS.load(Ordering::Acquire);
            let elapsed = now.saturating_sub(last);
            if elapsed < RECONNECT_COOLDOWN_MS {
                std::thread::sleep(Duration::from_millis(RECONNECT_COOLDOWN_MS - elapsed));
            }
            LAST_RECONNECT_MS.store(now_ms(), Ordering::Release);

            let arc_now = crate::plugins::follow_user::client_arc_inner();
            if arc_now != 0 {
                let n = REIDENTIFY_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
                let cfg = config::get();
                let target = if cfg.platform_spoofer_enabled {
                    cfg.platform_spoofer_target
                } else {
                    SpoofPlatform::Desktop
                };
                crate::log_line(&format!(
                    "[platform_spoofer] Instant Gateway reconnect #{n} (cmd=7) -> target={}",
                    target.label()
                ));
                let client_handle: usize = arc_now;
                unsafe {
                    let f: FnClientReconnectGateway = std::mem::transmute(reconn_va);
                    f(&client_handle as *const usize);
                }
            }
            RECONNECT_IN_FLIGHT.store(false, Ordering::Release);
        });
        return true;
    }

    if ORIG_HANDLE_FRAME.load(Ordering::Acquire) != 0 {
        PENDING_OP7_FALLBACK.store(true, Ordering::Release);
        let _ = crate::plugins::fake_mute_deafen::broadcast_voice_state();
        crate::log_line("[platform_spoofer] Armed OP 7 fallback Gateway reconnect");
        return true;
    }

    false
}

/// Reconnects Discord Phoenix's Gateway WebSocket live (`Client::reconnect_gateway`, `cmd = 7`)
/// without forcing a fresh `OP 2 IDENTIFY` (used by the Proxy plugin so the active WebSocket
/// immediately switches onto/off the configured proxy with zero restart).
pub fn trigger_live_gateway_reconnect() -> bool {
    let reconn_va = FN_CLIENT_RECONNECT_GW.load(Ordering::Acquire);
    let client_inner = crate::plugins::follow_user::client_arc_inner();
    if reconn_va != 0 && client_inner != 0 {
        if RECONNECT_IN_FLIGHT.swap(true, Ordering::AcqRel) {
            return true;
        }
        std::thread::spawn(move || {
            let now = now_ms();
            let last = LAST_RECONNECT_MS.load(Ordering::Acquire);
            let elapsed = now.saturating_sub(last);
            if elapsed < RECONNECT_COOLDOWN_MS {
                std::thread::sleep(Duration::from_millis(RECONNECT_COOLDOWN_MS - elapsed));
            }
            LAST_RECONNECT_MS.store(now_ms(), Ordering::Release);

            let arc_now = crate::plugins::follow_user::client_arc_inner();
            if arc_now != 0 {
                let client_handle: usize = arc_now;
                unsafe {
                    let f: FnClientReconnectGateway = std::mem::transmute(reconn_va);
                    f(&client_handle as *const usize);
                }
            }
            RECONNECT_IN_FLIGHT.store(false, Ordering::Release);
        });
        return true;
    }

    if ORIG_HANDLE_FRAME.load(Ordering::Acquire) != 0 {
        PENDING_OP7_FALLBACK.store(true, Ordering::Release);
        let _ = crate::plugins::fake_mute_deafen::broadcast_voice_state();
        return true;
    }

    false
}

/// Restarts Discord Phoenix through `leetcord.exe` (fallback for Legacy Beta 0.1 builds
/// without live Gateway hooks).
pub fn restart_discord() -> Result<(), String> {
    let dir = crate::dll_dir();
    let exe = dir.join("leetcord.exe");
    if !exe.exists() {
        return Err(format!("leetcord.exe not found in {}", dir.display()));
    }
    let inst_esc = dir.to_string_lossy().replace('\'', "''");
    let exe_esc = exe.to_string_lossy().replace('\'', "''");
    let pid = crate::current_pid();
    let script = format!(
        "$ErrorActionPreference='SilentlyContinue'; \
         Stop-Process -Id {pid} -Force; \
         Start-Sleep -Milliseconds 700; \
         Start-Process -FilePath '{exe_esc}' -WorkingDirectory '{inst_esc}'"
    );
    std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .spawn()
        .map_err(|e| format!("Failed launching restart helper: {e}"))?;
    Ok(())
}

/// Temporarily replaces a Rust `String` header (`[cap, ptr, len]` on Phoenix's rustc)
/// with a read-only static slice view during `Serialize::serialize`, returning the saved
/// 24 bytes so the caller restores them immediately after `orig()` returns.
#[inline]
unsafe fn swap_rust_string_readonly(slot: *mut usize, s: &'static str) -> [usize; 3] {
    let saved = [
        ptr::read_unaligned(slot),
        ptr::read_unaligned(slot.add(1)),
        ptr::read_unaligned(slot.add(2)),
    ];
    ptr::write_unaligned(slot, 0);
    ptr::write_unaligned(slot.add(1), s.as_ptr() as usize);
    ptr::write_unaligned(slot.add(2), s.len());
    saved
}

#[inline]
unsafe fn restore_rust_string(slot: *mut usize, saved: [usize; 3]) {
    ptr::write_unaligned(slot, saved[0]);
    ptr::write_unaligned(slot.add(1), saved[1]);
    ptr::write_unaligned(slot.add(2), saved[2]);
}

unsafe extern "C" fn detour_super_props_serialize(
    out: *mut u8,
    props: *mut u8,
    serializer: *mut u8,
) -> *mut u8 {
    let orig: FnSuperPropsSerialize =
        std::mem::transmute(ORIG_SUPER_PROPS_SER.load(Ordering::Acquire));
    let cfg = config::get();

    if cfg.platform_spoofer_enabled && !crate::is_critical_update_locked() && !props.is_null() {
        let (os_ovr, br_ovr) = spoof_values(cfg.platform_spoofer_target);
        if os_ovr.is_some() || br_ovr.is_some() {
            let os_slot = props.add(OS_FIELD_OFF.load(Ordering::Relaxed) as usize) as *mut usize;
            let br_slot =
                props.add(BROWSER_FIELD_OFF.load(Ordering::Relaxed) as usize) as *mut usize;

            let saved_os = os_ovr.map(|s| swap_rust_string_readonly(os_slot, s));
            let saved_br = br_ovr.map(|s| swap_rust_string_readonly(br_slot, s));
            let n = SPOOFED_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 3 {
                crate::log_line(&format!(
                    "[platform_spoofer] Spoofed SuperProperties (#{n}) -> target={} (os={:?}, browser={:?})",
                    cfg.platform_spoofer_target.label(),
                    os_ovr,
                    br_ovr
                ));
            }

            let res = orig(out, props, serializer);

            if let Some(s) = saved_br {
                restore_rust_string(br_slot, s);
            }
            if let Some(s) = saved_os {
                restore_rust_string(os_slot, s);
            }
            return res;
        }
    }

    orig(out, props, serializer)
}

/// Rewrites `"os"` and `"browser"` string values inside the `"properties":{...}` object
/// of a serialized Gateway `OP 2 IDENTIFY` JSON frame.
pub fn rewrite_identify_properties(json: &str, new_os: &str, new_browser: &str) -> Option<String> {
    let bytes = json.as_bytes();
    let prop_key = "\"properties\":";
    let key_pos = json.find(prop_key)?;
    let mut obj_start = key_pos + prop_key.len();
    while obj_start < bytes.len() && bytes[obj_start].is_ascii_whitespace() {
        obj_start += 1;
    }
    if obj_start >= bytes.len() || bytes[obj_start] != b'{' {
        return None;
    }

    let mut depth = 0usize;
    let mut in_str = false;
    let mut esc = false;
    let mut obj_end = None;
    for (idx, &b) in bytes.iter().enumerate().skip(obj_start) {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'{' => depth += 1,
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        obj_end = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    let obj_end = obj_end?;
    let props_slice = &json[obj_start..=obj_end];
    let updated_props = replace_json_string_field(props_slice, "os", new_os);
    let updated_props = replace_json_string_field(&updated_props, "browser", new_browser);

    let mut out = String::with_capacity(json.len() + 16);
    out.push_str(&json[..obj_start]);
    out.push_str(&updated_props);
    out.push_str(&json[obj_end + 1..]);
    Some(out)
}

fn replace_json_string_field(obj: &str, field: &str, new_val: &str) -> String {
    let bytes = obj.as_bytes();
    let fbytes = field.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'"' => {
                let key_start = i + 1;
                let Some(key_end) = scan_json_string_end(bytes, key_start) else {
                    break;
                };
                let mut after = key_end + 1;
                while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                    after += 1;
                }
                if depth == 1 && after < bytes.len() && bytes[after] == b':' {
                    let is_target = &bytes[key_start..key_end] == fbytes;
                    let mut val_pos = after + 1;
                    while val_pos < bytes.len() && bytes[val_pos].is_ascii_whitespace() {
                        val_pos += 1;
                    }
                    if is_target && val_pos < bytes.len() && bytes[val_pos] == b'"' {
                        if let Some(val_end) = scan_json_string_end(bytes, val_pos + 1) {
                            let mut out = String::with_capacity(obj.len() + new_val.len());
                            out.push_str(&obj[..val_pos + 1]);
                            out.push_str(new_val);
                            out.push_str(&obj[val_end..]);
                            return out;
                        }
                    }
                }
                i = key_end + 1;
            }
            _ => i += 1,
        }
    }
    obj.to_string()
}

fn scan_json_string_end(bytes: &[u8], start_after_quote: usize) -> Option<usize> {
    let mut i = start_after_quote;
    let mut esc = false;
    while i < bytes.len() {
        let b = bytes[i];
        if esc {
            esc = false;
        } else if b == b'\\' {
            esc = true;
        } else if b == b'"' {
            return Some(i);
        }
        i += 1;
    }
    None
}

unsafe extern "C" fn detour_build_resume_or_identify(
    out: *mut u8,
    session: *mut u8,
    now_ms_arg: usize,
) -> *mut u8 {
    let orig: FnBuildResumeOrIdentify =
        std::mem::transmute(ORIG_BUILD_RESUME_OR_IDENTIFY.load(Ordering::Acquire));

    if !session.is_null()
        && !crate::is_critical_update_locked()
        && FORCE_FRESH_IDENTIFY.swap(false, Ordering::AcqRel)
    {
        let sid_off = SESSION_ID_OFF.load(Ordering::Relaxed) as usize;
        let sid_cap_ptr = session.add(sid_off) as *mut usize;
        let orig_cap = ptr::read_unaligned(sid_cap_ptr);
        ptr::write_unaligned(sid_cap_ptr, usize::MAX);
        let res = orig(out, session, now_ms_arg);
        ptr::write_unaligned(sid_cap_ptr, orig_cap);
        return res;
    }

    orig(out, session, now_ms_arg)
}

unsafe extern "C" fn detour_build_identify_frame(out: *mut u8, session: *mut u8) -> *mut u8 {
    let orig: FnBuildIdentifyFrame =
        std::mem::transmute(ORIG_BUILD_IDENTIFY.load(Ordering::Acquire));
    let res = orig(out, session);

    if crate::is_critical_update_locked() || out.is_null() {
        return res;
    }

    let cfg = config::get();
    // When disabled after previously spoofing live, restore Desktop cleanly on re-identify;
    // when disabled and never spoofed live, leave Discord's frame untouched.
    let was_live = LAST_LIVE_PLATFORM.load(Ordering::Acquire) != 0xFF;
    if !cfg.platform_spoofer_enabled && !was_live {
        return res;
    }

    let target = if cfg.platform_spoofer_enabled {
        cfg.platform_spoofer_target
    } else {
        SpoofPlatform::Desktop
    };

    let op_off = OUT_OP_OFF.load(Ordering::Relaxed) as usize;
    let json_off = OUT_JSON_OFF.load(Ordering::Relaxed) as usize;
    let op = ptr::read_unaligned(out.add(op_off) as *const u64);
    if op != 2 {
        return res;
    }

    let str_slot = out.add(json_off) as *mut usize;
    let cap = ptr::read_unaligned(str_slot);
    let data_ptr = ptr::read_unaligned(str_slot.add(1)) as *mut u8;
    let len = ptr::read_unaligned(str_slot.add(2));

    if data_ptr.is_null() || len < 32 || len > 65536 || cap < len {
        return res;
    }

    let raw_slice = std::slice::from_raw_parts(data_ptr, len);
    if !raw_slice.starts_with(b"{\"op\":2,") {
        return res;
    }
    let Ok(json_str) = std::str::from_utf8(raw_slice) else {
        return res;
    };

    let (new_os, new_browser) = live_spoof_values(target);
    let Some(updated) = rewrite_identify_properties(json_str, new_os, new_browser) else {
        return res;
    };

    let new_bytes = updated.as_bytes();
    if new_bytes.len() <= cap {
        ptr::copy_nonoverlapping(new_bytes.as_ptr(), data_ptr, new_bytes.len());
        ptr::write_unaligned(str_slot.add(2), new_bytes.len());
        let n = IDENTIFY_SPOOFED_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        if cfg.platform_spoofer_enabled {
            LAST_LIVE_PLATFORM.store(platform_index(target), Ordering::Release);
        } else {
            LAST_LIVE_PLATFORM.store(0xFF, Ordering::Release);
        }
        crate::log_line(&format!(
            "[platform_spoofer] Live IDENTIFY #{n} -> target={} (os={new_os:?}, browser={new_browser:?}, len={len}->{}B, cap={cap}B)",
            target.label(),
            new_bytes.len()
        ));
    }

    res
}

unsafe extern "C" fn detour_session_handle_frame(
    out: *mut u8,
    session: *mut u8,
    input: *const [usize; 2],
    meta: *const u8,
    a5: usize,
    a6: usize,
) -> *mut u8 {
    let orig: FnSessionHandleFrame =
        std::mem::transmute(ORIG_HANDLE_FRAME.load(Ordering::Acquire));

    if !session.is_null()
        && PENDING_OP7_FALLBACK.load(Ordering::Acquire)
        && !crate::is_critical_update_locked()
    {
        let now = now_ms();
        let last = LAST_RECONNECT_MS.load(Ordering::Acquire);
        if now.saturating_sub(last) >= RECONNECT_COOLDOWN_MS
            && PENDING_OP7_FALLBACK.swap(false, Ordering::AcqRel)
        {
            LAST_RECONNECT_MS.store(now, Ordering::Release);
            let enc_off = SESSION_ENCODING_OFF.load(Ordering::Relaxed) as usize;
            let orig_enc = *session.add(enc_off);
            *session.add(enc_off) = 0;

            let fake_input: [usize; 2] = [OP7_RECONNECT.as_ptr() as usize, OP7_RECONNECT.len()];
            let fake_meta: [usize; 5] = [0, 0, 0, OP7_RECONNECT.len(), 1];

            let n = REIDENTIFY_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            let cfg = config::get();
            crate::log_line(&format!(
                "[platform_spoofer] Fallback OP 7 (RECONNECT) #{n} -> target={} (orig_enc={orig_enc})",
                cfg.platform_spoofer_target.label()
            ));

            let res = orig(
                out,
                session,
                fake_input.as_ptr() as *const [usize; 2],
                fake_meta.as_ptr() as *const u8,
                a5,
                a6,
            );
            *session.add(enc_off) = orig_enc;
            return res;
        }
    }

    orig(out, session, input, meta, a5, a6)
}

// ============================================================================
// Auto-Resolver (Zero Hardcoded RVAs)
// ============================================================================

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn extract_preceding_r9_offset(window: &[u8]) -> Option<u32> {
    let n = window.len();
    for back in 4..=n {
        let i = n - back;
        let b0 = window[i];
        if (b0 == 0x4C || b0 == 0x4D) && window[i + 1] == 0x8D {
            let modrm = window[i + 2];
            if (modrm & 0xF8) == 0x48 && (modrm & 7) != 4 {
                let off = window[i + 3] as u32;
                if off <= 0x100 {
                    return Some(off);
                }
            }
            if (modrm & 0xF8) == 0x88 && (modrm & 7) != 4 && i + 7 <= n {
                let off = u32::from_le_bytes([
                    window[i + 3],
                    window[i + 4],
                    window[i + 5],
                    window[i + 6],
                ]);
                if off <= 0x400 {
                    return Some(off);
                }
            }
        }
    }
    None
}

/// Resolves `Client::reconnect_gateway(&Client)` (`cmd = 7`, 202B) via Discord's own
/// DevTools live bucketing switch (`"canary bucketing switched (CORE-64)"`).
fn resolve_client_reconnect_gateway(pe: &PeView) -> Option<u32> {
    let off = find_subslice(pe.rdata, b"canary bucketing switched (CORE-64)")?;
    let str_rva = pe.rdata_rva + off as u32;

    let text = pe.text;
    let end = text.len().saturating_sub(7);
    let scan_lea = |lo: usize, hi: usize| -> Option<(u32, u32)> {
        let mut i = lo;
        let lim = hi.min(end);
        while i < lim {
            let b = text[i];
            if (b == 0x48 || b == 0x4C) && text[i + 1] == 0x8D && (text[i + 2] & 0xC7) == 5 {
                let disp =
                    i32::from_le_bytes([text[i + 3], text[i + 4], text[i + 5], text[i + 6]]);
                let tgt = pe
                    .text_rva
                    .wrapping_add(i as u32)
                    .wrapping_add(7)
                    .wrapping_add(disp as u32);
                if tgt == str_rva {
                    return pe.enclosing_function(pe.text_rva + i as u32);
                }
                i += 7;
            } else {
                i += 1;
            }
        }
        None
    };

    let fast_lo = 0x0300_0000usize.min(end);
    let fast_hi = 0x0900_0000usize.min(end);
    let (ui_fb, ui_fe) = scan_lea(fast_lo, fast_hi)
        .or_else(|| scan_lea(0, fast_lo))
        .or_else(|| scan_lea(fast_hi, end))?;
    let ui_body = pe.text_slice(ui_fb, (ui_fe - ui_fb) as usize)?;

    let mut send_cmd_rva: Option<u32> = None;
    for i in 0..ui_body.len().saturating_sub(5) {
        if ui_body[i] == 0xE8 {
            let disp = i32::from_le_bytes([
                ui_body[i + 1],
                ui_body[i + 2],
                ui_body[i + 3],
                ui_body[i + 4],
            ]);
            let tgt = ui_fb
                .wrapping_add(i as u32)
                .wrapping_add(5)
                .wrapping_add(disp as u32);
            if let Some((tfb, tfe)) = pe.enclosing_function(tgt) {
                if tfb == tgt && (300..700).contains(&(tfe - tfb)) {
                    if let Some(fb) = pe.text_slice(tfb, (tfe - tfb) as usize) {
                        for m in 0..fb.len().saturating_sub(16) {
                            if fb[m] == 0x48
                                && fb[m + 1] == 0xC7
                                && fb[m + 2] == 0x45
                                && fb[m + 4..m + 8] == [0x07, 0x00, 0x00, 0x00]
                            {
                                let j_hi = (m + 20).min(fb.len().saturating_sub(5));
                                for j in (m + 8)..j_hi {
                                    if fb[j] == 0xE8 {
                                        let r2 = i32::from_le_bytes([
                                            fb[j + 1],
                                            fb[j + 2],
                                            fb[j + 3],
                                            fb[j + 4],
                                        ]);
                                        let sc = tfb
                                            .wrapping_add(j as u32)
                                            .wrapping_add(5)
                                            .wrapping_add(r2 as u32);
                                        if let Some((sfb, sfe)) = pe.enclosing_function(sc) {
                                            if sfb == sc && (180..320).contains(&(sfe - sfb)) {
                                                send_cmd_rva = Some(sfb);
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                            if send_cmd_rva.is_some() {
                                break;
                            }
                        }
                    }
                }
            }
            if send_cmd_rva.is_some() {
                break;
            }
        }
    }

    let send_cmd = send_cmd_rva?;

    let scan_lo = 0x0a00_0000usize.min(text.len());
    let scan_hi =
        ((send_cmd.saturating_sub(pe.text_rva)) as usize).min(text.len().saturating_sub(5));
    for i in scan_lo..scan_hi {
        if text[i] == 0xE8 {
            let rel = i32::from_le_bytes([text[i + 1], text[i + 2], text[i + 3], text[i + 4]]);
            let tgt = pe
                .text_rva
                .wrapping_add(i as u32)
                .wrapping_add(5)
                .wrapping_add(rel as u32);
            if tgt == send_cmd {
                if let Some((wfb, wfe)) = pe.enclosing_function(pe.text_rva + i as u32) {
                    if (150..260).contains(&(wfe - wfb)) {
                        let ctx_lo = i.saturating_sub(24);
                        if find_subslice(&text[ctx_lo..i], &[0x07, 0x00, 0x00, 0x00]).is_some() {
                            return Some(wfb);
                        }
                    }
                }
            }
        }
    }

    None
}

pub fn verify_signatures(pe: &PeView) -> ResolvedPlatformSpoofer {
    // 1. Resolve `SuperProperties::serialize` + `(os_off, browser_off)`
    let sp_rva =
        find_subslice(pe.rdata, b"SuperPropertiesos_arch").map(|o| pe.rdata_rva + o as u32);
    let os_br_base = find_subslice(pe.rdata, b"osbrowserdevice").map(|o| pe.rdata_rva + o as u32);

    let text = pe.text;
    let end = text.len().saturating_sub(7);
    let mut super_props_ser_rva = None;
    let mut os_off = 0x10u32;
    let mut browser_off = 0x28u32;

    if let Some(sp_target) = sp_rva {
        let scan_sp = |lo: usize, hi: usize| -> Option<(u32, u32)> {
            let mut i = lo;
            let lim = hi.min(end);
            while i < lim {
                let b = text[i];
                if (b == 0x48 || b == 0x4C) && text[i + 1] == 0x8D && (text[i + 2] & 0xC7) == 5 {
                    let disp =
                        i32::from_le_bytes([text[i + 3], text[i + 4], text[i + 5], text[i + 6]]);
                    let tgt = pe
                        .text_rva
                        .wrapping_add(i as u32)
                        .wrapping_add(7)
                        .wrapping_add(disp as u32);
                    if tgt == sp_target {
                        if let Some((fb, fe)) = pe.enclosing_function(pe.text_rva + i as u32) {
                            if (600..5000).contains(&(fe - fb)) {
                                return Some((fb, fe));
                            }
                        }
                    }
                    i += 7;
                } else {
                    i += 1;
                }
            }
            None
        };
        let fast_start = end.saturating_sub(0x0500_0000).min(0x0b00_0000);
        if let Some((fb, fe)) = scan_sp(fast_start, end).or_else(|| scan_sp(0, fast_start)) {
            super_props_ser_rva = Some(fb);
            if let (Some(base_str), Some(body)) =
                (os_br_base, pe.text_slice(fb, (fe - fb) as usize))
            {
                let os_rva = base_str;
                let br_rva = base_str + 2;
                let mut k = 0usize;
                while k + 7 <= body.len() {
                    let b = body[k];
                    if (b == 0x48 || b == 0x4C)
                        && body[k + 1] == 0x8D
                        && (body[k + 2] & 0xC7) == 5
                    {
                        let disp = i32::from_le_bytes([
                            body[k + 3],
                            body[k + 4],
                            body[k + 5],
                            body[k + 6],
                        ]);
                        let tgt = fb
                            .wrapping_add(k as u32)
                            .wrapping_add(7)
                            .wrapping_add(disp as u32);
                        let win_lo = k.saturating_sub(24);
                        if tgt == os_rva {
                            if let Some(off) = extract_preceding_r9_offset(&body[win_lo..k]) {
                                os_off = off;
                            }
                        } else if tgt == br_rva {
                            if let Some(off) = extract_preceding_r9_offset(&body[win_lo..k]) {
                                browser_off = off;
                            }
                        }
                        k += 7;
                    } else {
                        k += 1;
                    }
                }
            }
        }
    }

    // 2. Resolve live Gateway hooks (`build_identify_frame`, `build_resume_or_identify`,
    //    `handle_frame`) and `Client::reconnect_gateway` (`cmd = 7`).
    const GW_ANCHOR: &[u8] = b"READYRESUMED{}\x02\x06{\"op\":";
    let mut out_op_off = 0x48u32;
    let mut out_json_off = 0x50u32;
    let mut session_encoding_off = 0x1B2u32;
    let mut session_id_off = 0x1C8u32;
    let mut handle_fn: Option<(u32, u32)> = None;
    let mut identify_fn: Option<(u32, u32)> = None;
    let mut resume_fn: Option<(u32, u32)> = None;

    let client_reconnect_gw_rva = resolve_client_reconnect_gateway(pe);

    if let Some(off) = find_subslice(pe.rdata, GW_ANCHOR) {
        let anchor_rva = pe.rdata_rva + off as u32;
        let resumed_rva = anchor_rva + 5;
        let fmt_rva = anchor_rva + 15;

        let scan_gw = |lo: usize,
                       hi: usize,
                       h_out: &mut Option<(u32, u32)>,
                       i_out: &mut Option<(u32, u32)>| {
            let mut i = lo;
            let lim = hi.min(end);
            while i < lim {
                let b = text[i];
                if (b == 0x48 || b == 0x4C) && text[i + 1] == 0x8D && (text[i + 2] & 0xC7) == 5 {
                    let disp =
                        i32::from_le_bytes([text[i + 3], text[i + 4], text[i + 5], text[i + 6]]);
                    let tgt = pe
                        .text_rva
                        .wrapping_add(i as u32)
                        .wrapping_add(7)
                        .wrapping_add(disp as u32);
                    if tgt == resumed_rva && h_out.is_none() {
                        if let Some((fb, fe)) = pe.enclosing_function(pe.text_rva + i as u32) {
                            if (4000..15000).contains(&(fe - fb)) {
                                *h_out = Some((fb, fe));
                            }
                        }
                    } else if tgt == fmt_rva && i_out.is_none() {
                        if let Some((fb, fe)) = pe.enclosing_function(pe.text_rva + i as u32) {
                            if (1500..8000).contains(&(fe - fb)) {
                                if let Some(body) = pe.text_slice(fb, (fe - fb) as usize) {
                                    if find_subslice(body, b"properti").is_some() {
                                        *i_out = Some((fb, fe));
                                    }
                                }
                            }
                        }
                    }
                    if h_out.is_some() && i_out.is_some() {
                        return;
                    }
                    i += 7;
                } else {
                    i += 1;
                }
            }
        };

        let fast_start = end.saturating_sub(0x0600_0000).min(0x0b00_0000);
        scan_gw(fast_start, end, &mut handle_fn, &mut identify_fn);
        if handle_fn.is_none() || identify_fn.is_none() {
            scan_gw(0, fast_start, &mut handle_fn, &mut identify_fn);
        }

        if let Some((ifb, _)) = identify_fn {
            let s_lo = ifb.saturating_sub(0x4000);
            if let Some(sb) = pe.text_slice(s_lo, (ifb - s_lo) as usize) {
                for k in 0..sb.len().saturating_sub(5) {
                    if sb[k] == 0xE9 {
                        let disp =
                            i32::from_le_bytes([sb[k + 1], sb[k + 2], sb[k + 3], sb[k + 4]]);
                        let tgt = s_lo
                            .wrapping_add(k as u32)
                            .wrapping_add(5)
                            .wrapping_add(disp as u32);
                        if tgt == ifb {
                            if let Some((rfb, rfe)) = pe.enclosing_function(s_lo + k as u32) {
                                if (1500..5000).contains(&(rfe - rfb)) {
                                    resume_fn = Some((rfb, rfe));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some((rfb, _)) = resume_fn {
            if let Some(head) = pe.text_slice(rfb, 0x60) {
                for w in head.windows(8) {
                    if w[0] == 0x48 && w[1] == 0x83 && w[2] == 0xBA && w[7] == 0xFF {
                        let o = u32::from_le_bytes([w[3], w[4], w[5], w[6]]);
                        if (0x100..0x400).contains(&o) {
                            session_id_off = o;
                            break;
                        }
                    }
                }
            }
        }

        if let Some((hfb, _)) = handle_fn {
            if let Some(head) = pe.text_slice(hfb, 0x100) {
                for w in head.windows(7) {
                    if w[0] == 0x80 && w[1] == 0xBE && w[6] == 0x01 {
                        let o = u32::from_le_bytes([w[2], w[3], w[4], w[5]]);
                        if (0x100..0x400).contains(&o) {
                            session_encoding_off = o;
                            break;
                        }
                    }
                }
            }
        }

        if let Some((ifb, ife)) = identify_fn {
            if let Some(body) = pe.text_slice(ifb, (ife - ifb) as usize) {
                for w in body.windows(8) {
                    if w[0] == 0x48
                        && w[1] == 0xC7
                        && w[2] == 0x46
                        && w[4] == 0x02
                        && w[5] == 0x00
                        && w[6] == 0x00
                        && w[7] == 0x00
                    {
                        let op_o = w[3] as u32;
                        if (0x20..=0x70).contains(&op_o) {
                            out_op_off = op_o;
                            out_json_off = op_o + 8;
                            break;
                        }
                    }
                }
            }
        }
    }

    ResolvedPlatformSpoofer {
        super_props_ser_rva,
        os_off,
        browser_off,
        build_identify_rva: identify_fn.map(|(b, _)| b),
        build_resume_or_identify_rva: resume_fn.map(|(b, _)| b),
        handle_frame_rva: handle_fn.map(|(b, _)| b),
        client_reconnect_gw_rva,
        out_op_off,
        out_json_off,
        session_encoding_off,
        session_id_off,
    }
}

pub fn init(base: usize, pe: &PeView) {
    let res = verify_signatures(pe);
    OS_FIELD_OFF.store(res.os_off, Ordering::Release);
    BROWSER_FIELD_OFF.store(res.browser_off, Ordering::Release);
    OUT_OP_OFF.store(res.out_op_off, Ordering::Release);
    OUT_JSON_OFF.store(res.out_json_off, Ordering::Release);
    SESSION_ENCODING_OFF.store(res.session_encoding_off, Ordering::Release);
    SESSION_ID_OFF.store(res.session_id_off, Ordering::Release);

    if let Some(rva) = res.client_reconnect_gw_rva {
        FN_CLIENT_RECONNECT_GW.store(base + rva as usize, Ordering::Release);
        crate::log_line(&format!(
            "[platform_spoofer] Resolved Client::reconnect_gateway (cmd=7) @ 0x{:x} (rva=0x{rva:x})",
            base + rva as usize
        ));
    }

    let has_gw = res.build_identify_rva.is_some() || res.handle_frame_rva.is_some();
    let total = if has_gw { 4u32 } else { 1u32 };
    HOOKS_TOTAL.store(total, Ordering::Release);
    let mut active = 0u32;

    if let Some(rva) = res.super_props_ser_rva {
        let addr = base + rva as usize;
        match unsafe {
            detour::install_hook(addr, detour_super_props_serialize as *const () as usize)
        } {
            Ok(h) => {
                ORIG_SUPER_PROPS_SER.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[platform_spoofer] Hooked SuperProperties::serialize          @ 0x{addr:x} (rva=0x{rva:x}, os=+0x{:x}, browser=+0x{:x}, stolen={}B)",
                    res.os_off, res.browser_off, h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[platform_spoofer] ERROR hooking SuperProperties::serialize: {e}"
            )),
        }
    } else {
        crate::log_line("[platform_spoofer] WARN: failed to resolve SuperProperties::serialize");
    }

    if let Some(rva) = res.build_identify_rva {
        let addr = base + rva as usize;
        match unsafe {
            detour::install_hook(addr, detour_build_identify_frame as *const () as usize)
        } {
            Ok(h) => {
                ORIG_BUILD_IDENTIFY.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[platform_spoofer] Hooked Gateway::build_identify_frame       @ 0x{addr:x} (rva=0x{rva:x}, op=+0x{:x}, json=+0x{:x}, stolen={}B)",
                    res.out_op_off, res.out_json_off, h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[platform_spoofer] ERROR hooking build_identify_frame: {e}"
            )),
        }
    }

    if let Some(rva) = res.build_resume_or_identify_rva {
        let addr = base + rva as usize;
        match unsafe {
            detour::install_hook(addr, detour_build_resume_or_identify as *const () as usize)
        } {
            Ok(h) => {
                ORIG_BUILD_RESUME_OR_IDENTIFY.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[platform_spoofer] Hooked Gateway::build_resume_or_identify   @ 0x{addr:x} (rva=0x{rva:x}, sid=+0x{:x}, stolen={}B)",
                    res.session_id_off, h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[platform_spoofer] ERROR hooking build_resume_or_identify: {e}"
            )),
        }
    }

    if let Some(rva) = res.handle_frame_rva {
        let addr = base + rva as usize;
        match unsafe {
            detour::install_hook(addr, detour_session_handle_frame as *const () as usize)
        } {
            Ok(h) => {
                ORIG_HANDLE_FRAME.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[platform_spoofer] Hooked Gateway::handle_frame               @ 0x{addr:x} (rva=0x{rva:x}, enc=+0x{:x}, stolen={}B)",
                    res.session_encoding_off, h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[platform_spoofer] ERROR hooking handle_frame: {e}"
            )),
        }
    }

    HOOKS_ACTIVE.store(active, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_r9_field_offsets_from_serialize_body() {
        let win_os = [0x4D, 0x8D, 0x4E, 0x10, 0xC6, 0x85, 0x9F, 0x00, 0x00, 0x00, 0x01];
        assert_eq!(extract_preceding_r9_offset(&win_os), Some(0x10));
        let win_br = [0x4D, 0x8D, 0x4E, 0x28, 0xC6, 0x85, 0x9F, 0x00, 0x00, 0x00, 0x01];
        assert_eq!(extract_preceding_r9_offset(&win_br), Some(0x28));
    }

    #[test]
    fn spoof_values_match_illegalcord_platforms() {
        assert_eq!(spoof_values(SpoofPlatform::Desktop), (None, None));
        assert_eq!(spoof_values(SpoofPlatform::Web), (None, Some("Discord Web")));
        assert_eq!(spoof_values(SpoofPlatform::Android), (None, Some("Discord Android")));
        assert_eq!(spoof_values(SpoofPlatform::Ios), (None, Some("Discord iOS")));
        assert_eq!(spoof_values(SpoofPlatform::Xbox), (None, Some("Discord Embedded")));
        assert_eq!(spoof_values(SpoofPlatform::PlayStation), (None, Some("Discord Embedded")));
        assert_eq!(spoof_values(SpoofPlatform::Vr), (Some("android"), Some("Discord VR")));
    }

    #[test]
    fn rewrites_identify_properties_cleanly_for_all_platforms() {
        let sample = r#"{"op":2,"d":{"token":"abc","capabilities":16381,"properties":{"os":"Windows","browser":"Discord Client","device":"","os_version":"10.0"},"presence":{"status":"online","browser":"leave_me_alone"},"compress":false}}"#;

        let android = rewrite_identify_properties(sample, "Windows", "Discord Android").unwrap();
        assert!(android.contains(r#""os":"Windows""#));
        assert!(android.contains(r#""browser":"Discord Android""#));
        assert!(android.contains(r#""browser":"leave_me_alone""#));

        let vr = rewrite_identify_properties(&android, "android", "Discord VR").unwrap();
        assert!(vr.contains(r#""os":"android""#));
        assert!(vr.contains(r#""browser":"Discord VR""#));

        let back = rewrite_identify_properties(&vr, "Windows", "Discord Client").unwrap();
        assert_eq!(back, sample);
    }

    #[test]
    fn live_spoof_values_cover_all_platforms() {
        assert_eq!(live_spoof_values(SpoofPlatform::Desktop), ("Windows", "Discord Client"));
        assert_eq!(live_spoof_values(SpoofPlatform::Web), ("Windows", "Discord Web"));
        assert_eq!(live_spoof_values(SpoofPlatform::Android), ("Windows", "Discord Android"));
        assert_eq!(live_spoof_values(SpoofPlatform::Ios), ("Windows", "Discord iOS"));
        assert_eq!(live_spoof_values(SpoofPlatform::Xbox), ("Windows", "Discord Embedded"));
        assert_eq!(live_spoof_values(SpoofPlatform::PlayStation), ("Windows", "Discord Embedded"));
        assert_eq!(live_spoof_values(SpoofPlatform::Vr), ("android", "Discord VR"));
    }
}
