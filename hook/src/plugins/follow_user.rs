//! Leetcord Built-in Plugin: Follow User
//!
//! Tracks voice state updates from Discord Phoenix's Gateway dispatch table
//! (`VOICE_STATE_UPDATE` / `VOICE_STATE_UPDATE_BATCH`) and automatically joins
//! or leaves voice channels to stay with a selected target user ID via
//! `Client::join_voice_channel` and `Client::disconnect_voice`.
//!
//! Zero hardcoded RVAs. Works across Official Discord Phoenix 2.0 (Stable & Canary);
//! voice channel join/disconnect calls gracefully degrade on Legacy Beta 0.1.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config;
use crate::detour;
use crate::offsets::PeView;

#[repr(C)]
struct DispatchEvent {
    name_ptr: *const u8,
    name_len: usize,
    json_ptr: *const u8,
    json_len: usize,
}

type FnDispatchHandler = unsafe extern "C" fn(
    out: *mut u8,
    state: *mut u8,
    event: *const DispatchEvent,
    change_set: *mut u8,
) -> *mut u8;

/// `Client::join_voice_channel(out: *mut [u8; 0x80], client: &Client, channel_id: u64, flag: u8)`
type FnJoinVoiceChannel = unsafe extern "C" fn(
    out: *mut [u8; 0x80],
    client: *const usize,
    channel_id: u64,
    flag: u8,
) -> *mut [u8; 0x80];

/// `Client::disconnect_voice(client: &Client) -> u8`
type FnDisconnectVoice = unsafe extern "C" fn(client: *const usize) -> u8;

static ORIG_VOICE_STATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_VOICE_STATE_BATCH: AtomicUsize = AtomicUsize::new(0);
static FN_JOIN_VOICE: AtomicUsize = AtomicUsize::new(0);
static FN_DISCONNECT_VOICE: AtomicUsize = AtomicUsize::new(0);

/// Captured singleton `ArcInner<ClientInner>` heap pointer (dereferenced from `&Client`).
static CLIENT_ARC_INNER: AtomicUsize = AtomicUsize::new(0);

static HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static HOOKS_TOTAL: AtomicU32 = AtomicU32::new(2);
static FOLLOW_JUMPS: AtomicU64 = AtomicU64::new(0);
static SELF_VOICE_CHANNEL: AtomicU64 = AtomicU64::new(0);
static LAST_ACTION_MS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct SeenVoiceUser {
    pub user_id: u64,
    pub channel_id: u64,
    pub display_name: String,
    pub last_seen_ms: u64,
}

static VOICE_USERS: OnceLock<Mutex<HashMap<u64, SeenVoiceUser>>> = OnceLock::new();

fn voice_users() -> &'static Mutex<HashMap<u64, SeenVoiceUser>> {
    VOICE_USERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug)]
pub struct FollowUserStats {
    pub hooks_active: u32,
    pub hooks_total: u32,
    pub follow_jumps: u64,
    pub has_client: bool,
    pub can_join: bool,
    pub can_disconnect: bool,
    pub target_channel_id: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedFollowUser {
    pub voice_state_rva: Option<u32>,
    pub voice_state_batch_rva: Option<u32>,
    pub join_voice_rva: Option<u32>,
    pub disconnect_voice_rva: Option<u32>,
}

/// Captures the singleton `ArcInner<ClientInner>` pointer from any `&Client` argument
/// (`flush_metrics_v2`, `send_typing`, `ring_call`).
pub fn observe_client_arc(client_ref: *const u8) {
    if client_ref.is_null() {
        return;
    }
    let arc_inner = unsafe { *(client_ref as *const usize) };
    if arc_inner > 0x10000 {
        CLIENT_ARC_INNER.store(arc_inner, Ordering::Release);
    }
}

/// Returns the captured singleton `ArcInner<ClientInner>` pointer (0 if not yet observed).
pub fn client_arc_inner() -> usize {
    CLIENT_ARC_INNER.load(Ordering::Acquire)
}

/// Returns true if `user_id` is currently the active Follow User target.
pub fn is_following(user_id: u64) -> bool {
    if user_id == 0 {
        return false;
    }
    config::get()
        .follow_user_target_id
        .trim()
        .parse::<u64>()
        .map(|id| id == user_id)
        .unwrap_or(false)
}

/// Toggles following `user_id` (used by the native Discord User Context Menu checkbox).
/// Returns the new following state (`true` = now following `user_id`, `false` = unfollowed).
pub fn toggle_follow_user(user_id: u64) -> bool {
    if user_id == 0 {
        return false;
    }
    if is_following(user_id) {
        unfollow();
        crate::log_line(&format!("[follow_user] Unfollowed user {user_id} (context menu)"));
        false
    } else {
        set_target_user(&user_id.to_string());
        crate::log_line(&format!("[follow_user] Now following user {user_id} (context menu)"));
        true
    }
}

pub fn stats_snapshot() -> FollowUserStats {
    let target_id = config::get()
        .follow_user_target_id
        .trim()
        .parse::<u64>()
        .unwrap_or(0);
    let target_ch = if target_id != 0 {
        voice_users()
            .lock()
            .ok()
            .and_then(|m| m.get(&target_id).map(|u| u.channel_id))
            .unwrap_or(0)
    } else {
        0
    };

    FollowUserStats {
        hooks_active: HOOKS_ACTIVE.load(Ordering::Relaxed),
        hooks_total: HOOKS_TOTAL.load(Ordering::Relaxed),
        follow_jumps: FOLLOW_JUMPS.load(Ordering::Relaxed),
        has_client: CLIENT_ARC_INNER.load(Ordering::Acquire) != 0,
        can_join: FN_JOIN_VOICE.load(Ordering::Acquire) != 0,
        can_disconnect: FN_DISCONNECT_VOICE.load(Ordering::Acquire) != 0,
        target_channel_id: target_ch,
    }
}

/// Returns up to `limit` most recently active users currently in a voice channel.
pub fn recent_voice_users(limit: usize) -> Vec<SeenVoiceUser> {
    let self_id = crate::plugins::msglog::self_user_id_u64();
    let Ok(map) = voice_users().lock() else {
        return Vec::new();
    };
    let mut list: Vec<SeenVoiceUser> = map
        .values()
        .filter(|u| u.channel_id != 0 && u.user_id != self_id)
        .cloned()
        .collect();
    list.sort_by(|a, b| b.last_seen_ms.cmp(&a.last_seen_ms));
    list.truncate(limit);
    list
}

/// Sets a new target user ID (and optionally jumps to their current VC immediately).
pub fn set_target_user(user_id: &str) {
    let clean: String = user_id.chars().filter(|c| c.is_ascii_digit()).collect();
    let _ = config::update(|c| {
        c.follow_user_target_id = clean.clone();
    });
    if !clean.is_empty() {
        let cfg = config::get();
        if cfg.follow_user_enabled && cfg.follow_user_execute_on_follow {
            trigger_follow_now();
        }
    }
}

pub fn unfollow() {
    let _ = config::update(|c| {
        c.follow_user_target_id.clear();
    });
}

/// Immediately jumps to the currently followed user's voice channel (if known).
pub fn trigger_follow_now() -> bool {
    let cfg = config::get();
    if crate::is_critical_update_locked() {
        return false;
    }
    let Ok(target_id) = cfg.follow_user_target_id.trim().parse::<u64>() else {
        return false;
    };
    if target_id == 0 {
        return false;
    }
    let ch_id = voice_users()
        .lock()
        .ok()
        .and_then(|m| m.get(&target_id).map(|u| u.channel_id))
        .unwrap_or(0);
    if ch_id != 0 {
        schedule_join_channel(ch_id, "manual follow");
        true
    } else if cfg.follow_user_follow_leave {
        schedule_disconnect("target not in voice");
        true
    } else {
        false
    }
}

fn try_acquire_cooldown() -> bool {
    let now = now_ms();
    let prev = LAST_ACTION_MS.load(Ordering::Relaxed);
    if now.saturating_sub(prev) < 600 {
        return false;
    }
    LAST_ACTION_MS
        .compare_exchange(prev, now, Ordering::SeqCst, Ordering::Relaxed)
        .is_ok()
}

fn schedule_join_channel(channel_id: u64, reason: &'static str) {
    if channel_id == 0 {
        return;
    }
    let join_va = FN_JOIN_VOICE.load(Ordering::Acquire);
    let arc_inner = CLIENT_ARC_INNER.load(Ordering::Acquire);
    if join_va == 0 || arc_inner == 0 {
        crate::log_line("[follow_user] Cannot join voice yet (client handle not ready).");
        return;
    }
    if !try_acquire_cooldown() {
        return;
    }

    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        let arc_now = CLIENT_ARC_INNER.load(Ordering::Acquire);
        if arc_now == 0 {
            return;
        }
        let client_handle: usize = arc_now;
        let mut out_buf = [0u8; 0x80];
        unsafe {
            let f: FnJoinVoiceChannel = std::mem::transmute(join_va);
            f(
                &mut out_buf as *mut [u8; 0x80],
                &client_handle as *const usize,
                channel_id,
                0,
            );
        }
        FOLLOW_JUMPS.fetch_add(1, Ordering::Relaxed);
        crate::log_line(&format!(
            "[follow_user] Joined voice channel {channel_id} ({reason})"
        ));
    });
}

fn schedule_disconnect(reason: &'static str) {
    let disc_va = FN_DISCONNECT_VOICE.load(Ordering::Acquire);
    let arc_inner = CLIENT_ARC_INNER.load(Ordering::Acquire);
    if disc_va == 0 || arc_inner == 0 {
        return;
    }
    if !try_acquire_cooldown() {
        return;
    }

    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        let arc_now = CLIENT_ARC_INNER.load(Ordering::Acquire);
        if arc_now == 0 {
            return;
        }
        let client_handle: usize = arc_now;
        unsafe {
            let f: FnDisconnectVoice = std::mem::transmute(disc_va);
            let _ = f(&client_handle as *const usize);
        }
        FOLLOW_JUMPS.fetch_add(1, Ordering::Relaxed);
        crate::log_line(&format!("[follow_user] Disconnected from voice ({reason})"));
    });
}

// ============================================================================
// Gateway Voice State Parsing & Detours
// ============================================================================

fn extract_json_str(obj: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let pos = obj.find(&needle)?;
    let rest = obj[pos + needle.len()..].trim_start().strip_prefix(':')?.trim_start();
    if rest.starts_with("null") {
        return None;
    }
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut esc = false;
    for ch in rest.chars() {
        if esc {
            out.push(ch);
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn extract_json_u64(obj: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\"");
    let pos = obj.find(&needle)?;
    let rest = obj[pos + needle.len()..].trim_start().strip_prefix(':')?.trim_start();
    if rest.starts_with("null") {
        return None;
    }
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if end == 0 {
        return None;
    }
    rest[..end].parse::<u64>().ok()
}

fn handle_single_voice_state(obj: &str) {
    let Some(user_id) = extract_json_u64(obj, "user_id") else {
        return;
    };
    let channel_id = extract_json_u64(obj, "channel_id").unwrap_or(0);
    let display_name = extract_json_str(obj, "global_name")
        .or_else(|| extract_json_str(obj, "nick"))
        .or_else(|| extract_json_str(obj, "username"))
        .unwrap_or_default();

    let ts = now_ms();
    let prev_ch = if let Ok(mut map) = voice_users().lock() {
        if map.len() > 1024 {
            map.retain(|_, v| v.channel_id != 0);
        }
        let prev = map.get(&user_id).map(|u| u.channel_id).unwrap_or(0);
        let name = if !display_name.is_empty() {
            display_name
        } else {
            map.get(&user_id)
                .map(|u| u.display_name.clone())
                .unwrap_or_else(|| format!("User {user_id}"))
        };
        map.insert(
            user_id,
            SeenVoiceUser {
                user_id,
                channel_id,
                display_name: name,
                last_seen_ms: ts,
            },
        );
        prev
    } else {
        0
    };

    let self_id = crate::plugins::msglog::self_user_id_u64();
    if self_id != 0 && user_id == self_id {
        let prev_self_ch = SELF_VOICE_CHANNEL.swap(channel_id, Ordering::Relaxed);
        let cfg = config::get();
        if cfg.follow_user_enabled
            && cfg.follow_user_auto_move_back
            && !cfg.follow_user_only_manual
            && !crate::is_critical_update_locked()
        {
            if let Ok(target_id) = cfg.follow_user_target_id.trim().parse::<u64>() {
                if target_id != 0 && target_id != self_id {
                    let target_ch = voice_users()
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&target_id).map(|u| u.channel_id))
                        .unwrap_or(0);
                    // Only move back if we WERE in the target's VC and got moved to another VC
                    if target_ch != 0
                        && prev_self_ch == target_ch
                        && channel_id != 0
                        && channel_id != target_ch
                    {
                        schedule_join_channel(target_ch, "auto move back");
                    }
                }
            }
        }
        return;
    }

    let cfg = config::get();
    if !cfg.follow_user_enabled
        || cfg.follow_user_only_manual
        || crate::is_critical_update_locked()
    {
        return;
    }
    let Ok(target_id) = cfg.follow_user_target_id.trim().parse::<u64>() else {
        return;
    };
    if target_id == 0 || user_id != target_id || channel_id == prev_ch {
        return;
    }

    let my_ch = SELF_VOICE_CHANNEL.load(Ordering::Relaxed);
    if channel_id != 0 {
        if my_ch != channel_id {
            schedule_join_channel(channel_id, "target moved");
        }
    } else if cfg.follow_user_follow_leave && my_ch != 0 {
        schedule_disconnect("target left voice");
    }
}

fn process_voice_state_json(json: &str) {
    if let Some(arr_pos) = json.find("\"voice_states\"") {
        let slice = &json[arr_pos..];
        if let Some(arr_start) = slice.find('[') {
            let bytes = slice.as_bytes();
            let mut pos = arr_start + 1;
            let mut depth = 1i32;
            let mut obj_start: Option<usize> = None;
            let mut in_str = false;
            let mut esc = false;

            while pos < bytes.len() && depth > 0 {
                let b = bytes[pos];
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
                        b'[' => depth += 1,
                        b']' => depth -= 1,
                        b'{' => {
                            if depth == 1 {
                                obj_start = Some(pos);
                            }
                            depth += 1;
                        }
                        b'}' => {
                            depth -= 1;
                            if depth == 1 {
                                if let Some(st) = obj_start.take() {
                                    handle_single_voice_state(&slice[st..=pos]);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                pos += 1;
            }
            return;
        }
    }
    handle_single_voice_state(json);
}

unsafe fn read_event_json<'a>(event: *const DispatchEvent) -> Option<&'a str> {
    if event.is_null() {
        return None;
    }
    let ev = &*event;
    if ev.json_ptr.is_null() || ev.json_len == 0 || ev.json_len > 4 * 1024 * 1024 {
        return None;
    }
    let bytes = std::slice::from_raw_parts(ev.json_ptr, ev.json_len);
    std::str::from_utf8(bytes).ok()
}

unsafe extern "C" fn detour_voice_state(
    out: *mut u8,
    state: *mut u8,
    event: *const DispatchEvent,
    change_set: *mut u8,
) -> *mut u8 {
    if let Some(json) = read_event_json(event) {
        process_voice_state_json(json);
    }
    let orig: FnDispatchHandler = std::mem::transmute(ORIG_VOICE_STATE.load(Ordering::Acquire));
    orig(out, state, event, change_set)
}

unsafe extern "C" fn detour_voice_state_batch(
    out: *mut u8,
    state: *mut u8,
    event: *const DispatchEvent,
    change_set: *mut u8,
) -> *mut u8 {
    if let Some(json) = read_event_json(event) {
        process_voice_state_json(json);
    }
    let orig: FnDispatchHandler =
        std::mem::transmute(ORIG_VOICE_STATE_BATCH.load(Ordering::Acquire));
    orig(out, state, event, change_set)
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

fn find_lea_to_rva(pe: &PeView, target_rva: u32, start: usize, end: usize) -> Vec<u32> {
    let text = pe.text;
    let hi = end.min(text.len()).saturating_sub(7);
    let mut hits = Vec::new();
    let mut i = start;
    while i < hi {
        let b = text[i];
        if (b == 0x48 || b == 0x4C) && text[i + 1] == 0x8D && (text[i + 2] & 0xC7) == 5 {
            let disp = i32::from_le_bytes([text[i + 3], text[i + 4], text[i + 5], text[i + 6]]);
            let tgt = pe
                .text_rva
                .wrapping_add(i as u32)
                .wrapping_add(7)
                .wrapping_add(disp as u32);
            if tgt == target_rva {
                hits.push(pe.text_rva + i as u32);
            }
            i += 7;
        } else {
            i += 1;
        }
    }
    hits
}

fn find_callers(pe: &PeView, target_rva: u32) -> Vec<(u32, u32)> {
    let text = pe.text;
    let end = text.len().saturating_sub(5);
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < end {
        if text[i] == 0xE8 {
            let disp = i32::from_le_bytes([text[i + 1], text[i + 2], text[i + 3], text[i + 4]]);
            let tgt = pe
                .text_rva
                .wrapping_add(i as u32)
                .wrapping_add(5)
                .wrapping_add(disp as u32);
            if tgt == target_rva {
                if let Some(bounds) = pe.enclosing_function(pe.text_rva + i as u32) {
                    if !out.contains(&bounds) {
                        out.push(bounds);
                    }
                }
            }
        }
        i += 1;
    }
    out
}

fn resolve_dispatch_handler(pe: &PeView, event_name: &[u8]) -> Option<u32> {
    let rbytes = pe.rdata;
    let base = pe.image_base;
    let text_lo = base + pe.text_rva as u64;
    let text_hi = text_lo + pe.text.len() as u64;
    let rdata_lo = base + pe.rdata_rva as u64;
    let rdata_hi = rdata_lo + pe.rdata.len() as u64;
    let target_len = event_name.len() as u64;

    let mut off = 0usize;
    while off + 24 <= rbytes.len() {
        let len = u64::from_le_bytes(rbytes[off + 8..off + 16].try_into().unwrap());
        if len == target_len {
            let ptr_va = u64::from_le_bytes(rbytes[off..off + 8].try_into().unwrap());
            let fn_va = u64::from_le_bytes(rbytes[off + 16..off + 24].try_into().unwrap());
            if ptr_va >= rdata_lo
                && ptr_va + target_len <= rdata_hi
                && fn_va >= text_lo
                && fn_va + 32 < text_hi
            {
                let s_off = (ptr_va - rdata_lo) as usize;
                if &rbytes[s_off..s_off + event_name.len()] == event_name {
                    return Some((fn_va - base) as u32);
                }
            }
        }
        off += 8;
    }
    None
}

fn resolve_join_voice_channel(pe: &PeView) -> Option<u32> {
    let off = find_subslice(pe.rdata, b"CertifiedDeviceStore.voiceChannel")?;
    let anchor_rva = pe.rdata_rva + off as u32;

    let mut join_impl = None;
    for lea_rva in find_lea_to_rva(pe, anchor_rva, 0, pe.text.len()) {
        if let Some((fb, fe)) = pe.enclosing_function(lea_rva) {
            if (1000..6000).contains(&(fe - fb)) {
                join_impl = Some(fb);
                break;
            }
        }
    }
    let impl_rva = join_impl?;

    // Find the clean 4-arg wrapper `Client::join_voice_channel(out, &Client, channel_id, flag)`
    // (`push rsi; push rdi; sub rsp, ...; mov rsi, rcx; test r9b, r9b` -> `45 84 C9` in first 24B).
    for (fb, fe) in find_callers(pe, impl_rva) {
        let flen = fe - fb;
        if (140..340).contains(&flen) {
            if let Some(prol) = pe.text_slice(fb, 24) {
                if find_subslice(prol, &[0x45, 0x84, 0xC9]).is_some() {
                    return Some(fb);
                }
            }
        }
    }
    None
}

fn resolve_disconnect_voice(pe: &PeView) -> Option<u32> {
    let disc_off = find_subslice(pe.rdata, b"watch_and_leave::disconnect")?;
    let back_lo = disc_off.saturating_sub(260);
    let prefix = b"discord_desktop_voice::voice::op_runner::run<";
    let rel = find_subslice(&pe.rdata[back_lo..disc_off], prefix)?;
    let sym_rva = pe.rdata_rva + (back_lo + rel) as u32;

    // Locate vtable / constructor referencing this future name string, or direct LEA in `.text`
    // Actually in Phoenix, the future type name sits inside a tracing span or vtable metadata;
    // locate LEA to `sym_rva` in `.text`, which lives inside the `run<watch_and_leave::disconnect>` future!
    for lea_rva in find_lea_to_rva(pe, sym_rva, 0, pe.text.len()) {
        let Some((fb, fe)) = pe.enclosing_function(lea_rva) else {
            continue;
        };
        // Either `fb` itself is `poll`, or `fb` references the vtable whose `+0x18` is `poll`.
        // Scan direct calls inside `fb` first for `disconnect_voice` (size 150..420B containing `lock cmpxchg`).
        if let Some(rva) = find_disconnect_callee_in_fn(pe, fb, fe) {
            return Some(rva);
        }
        // Check if `fb` is a spawner whose `.rdata` vtable sits via LEA
        if let Some(body) = pe.text_slice(fb, (fe - fb) as usize) {
            let mut i = 0usize;
            while i + 7 <= body.len() {
                if (body[i] == 0x48 || body[i] == 0x4C)
                    && body[i + 1] == 0x8D
                    && (body[i + 2] & 0xC7) == 5
                {
                    let disp =
                        i32::from_le_bytes([body[i + 3], body[i + 4], body[i + 5], body[i + 6]]);
                    let vt_rva = fb
                        .wrapping_add(i as u32)
                        .wrapping_add(7)
                        .wrapping_add(disp as u32);
                    if vt_rva >= pe.rdata_rva
                        && (vt_rva - pe.rdata_rva) as usize + 0x20 <= pe.rdata.len()
                    {
                        let voff = (vt_rva - pe.rdata_rva) as usize;
                        let poll_va = u64::from_le_bytes(
                            pe.rdata[voff + 0x18..voff + 0x20].try_into().unwrap(),
                        );
                        let text_lo = pe.image_base + pe.text_rva as u64;
                        let text_hi = text_lo + pe.text.len() as u64;
                        if poll_va >= text_lo && poll_va < text_hi {
                            let poll_rva = (poll_va - pe.image_base) as u32;
                            if let Some((pfb, pfe)) = pe.enclosing_function(poll_rva) {
                                if let Some(rva) = find_disconnect_callee_in_fn(pe, pfb, pfe) {
                                    return Some(rva);
                                }
                            }
                        }
                    }
                    i += 7;
                } else {
                    i += 1;
                }
            }
        }
    }
    None
}

fn find_disconnect_callee_in_fn(pe: &PeView, fb: u32, fe: u32) -> Option<u32> {
    let body = pe.text_slice(fb, (fe - fb) as usize)?;
    let mut i = 0usize;
    while i + 5 <= body.len() {
        if body[i] == 0xE8 {
            let disp = i32::from_le_bytes([body[i + 1], body[i + 2], body[i + 3], body[i + 4]]);
            let tgt = fb
                .wrapping_add(i as u32)
                .wrapping_add(5)
                .wrapping_add(disp as u32);
            if let Some((cfb, cfe)) = pe.enclosing_function(tgt) {
                if cfb == tgt && (150..420).contains(&(cfe - cfb)) {
                    if let Some(cbody) = pe.text_slice(cfb, (cfe - cfb).min(80) as usize) {
                        // `Client::disconnect_voice` derefs `(%rcx)` (`48 8B 11`) and locks mutex (`F0 0F B0`)
                        if find_subslice(cbody, &[0x48, 0x8B, 0x11]).is_some()
                            && find_subslice(cbody, &[0xF0, 0x0F, 0xB0]).is_some()
                        {
                            return Some(cfb);
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

pub fn verify_signatures(pe: &PeView) -> ResolvedFollowUser {
    ResolvedFollowUser {
        voice_state_rva: resolve_dispatch_handler(pe, b"VOICE_STATE_UPDATE"),
        voice_state_batch_rva: resolve_dispatch_handler(pe, b"VOICE_STATE_UPDATE_BATCH"),
        join_voice_rva: resolve_join_voice_channel(pe),
        disconnect_voice_rva: resolve_disconnect_voice(pe),
    }
}

pub fn init(base: usize, pe: &PeView) {
    let res = verify_signatures(pe);
    let mut active = 0u32;
    let total = 2u32;
    HOOKS_TOTAL.store(total, Ordering::Release);

    if let Some(rva) = res.join_voice_rva {
        FN_JOIN_VOICE.store(base + rva as usize, Ordering::Release);
        crate::log_line(&format!(
            "[follow_user] Resolved Client::join_voice_channel @ 0x{:x} (rva=0x{rva:x})",
            base + rva as usize
        ));
    } else {
        crate::log_line("[follow_user] INFO: Client::join_voice_channel not found on this build");
    }

    if let Some(rva) = res.disconnect_voice_rva {
        FN_DISCONNECT_VOICE.store(base + rva as usize, Ordering::Release);
        crate::log_line(&format!(
            "[follow_user] Resolved Client::disconnect_voice   @ 0x{:x} (rva=0x{rva:x})",
            base + rva as usize
        ));
    } else {
        crate::log_line("[follow_user] INFO: Client::disconnect_voice not found on this build");
    }

    if let Some(rva) = res.voice_state_rva {
        let addr = base + rva as usize;
        match unsafe { detour::install_hook(addr, detour_voice_state as *const () as usize) } {
            Ok(h) => {
                ORIG_VOICE_STATE.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[follow_user] Hooked VOICE_STATE_UPDATE       @ 0x{addr:x} (rva=0x{rva:x}, stolen={}B)",
                    h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[follow_user] ERROR hooking VOICE_STATE_UPDATE: {e}"
            )),
        }
    } else {
        crate::log_line("[follow_user] WARN: failed to resolve VOICE_STATE_UPDATE");
    }

    if let Some(rva) = res.voice_state_batch_rva {
        let addr = base + rva as usize;
        match unsafe { detour::install_hook(addr, detour_voice_state_batch as *const () as usize) } {
            Ok(h) => {
                ORIG_VOICE_STATE_BATCH.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[follow_user] Hooked VOICE_STATE_UPDATE_BATCH @ 0x{addr:x} (rva=0x{rva:x}, stolen={}B)",
                    h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[follow_user] ERROR hooking VOICE_STATE_UPDATE_BATCH: {e}"
            )),
        }
    } else {
        crate::log_line("[follow_user] WARN: failed to resolve VOICE_STATE_UPDATE_BATCH");
    }

    HOOKS_ACTIVE.store(active, Ordering::Release);
    crate::log_line(&format!("[follow_user] Ready: {active}/{total} hooks active."));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_state_json_extractors_handle_join_and_leave() {
        let join = r#"{"user_id":"123456789","channel_id":"987654321","member":{"user":{"username":"alice","global_name":"Alice"}}}"#;
        assert_eq!(extract_json_u64(join, "user_id"), Some(123456789));
        assert_eq!(extract_json_u64(join, "channel_id"), Some(987654321));
        assert_eq!(extract_json_str(join, "global_name").as_deref(), Some("Alice"));

        let leave = r#"{"user_id":"123456789","channel_id":null}"#;
        assert_eq!(extract_json_u64(leave, "user_id"), Some(123456789));
        assert_eq!(extract_json_u64(leave, "channel_id"), None);
    }
}
