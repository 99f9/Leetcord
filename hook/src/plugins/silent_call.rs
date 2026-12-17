//! Leetcord Built-in Plugin: Silent Call
//!
//! Suppresses automatic `POST /channels/{id}/call/ring` requests when starting DM or
//! Group DM calls by hooking `Client::ring_call` directly. You connect to the call normally
//! and others can still see and join it, without ringing them. Manual right-click "Ring to Call"
//! requests with explicit recipients bypass `Client::ring_call` and keep working untouched.
//!
//! Zero hardcoded RVAs. Works across Official Discord Phoenix 2.0 (Stable & Canary)
//! and Legacy Beta 0.1.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::config;
use crate::detour;
use crate::offsets::PeView;

type FnRingCall = unsafe extern "C" fn(
    client: *const u8,
    channel_id: u64,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
);

static ORIG_RING_CALL: AtomicUsize = AtomicUsize::new(0);
static HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static SILENCED_CALLS: AtomicU64 = AtomicU64::new(0);

/// Channel ID -> Discord channel `type` (`1` = 1-on-1 DM, `3` = Group DM).
static CHANNEL_TYPES: OnceLock<Mutex<HashMap<u64, u8>>> = OnceLock::new();

fn ch_types() -> &'static Mutex<HashMap<u64, u8>> {
    CHANNEL_TYPES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Records channel types (`1` = DM, `3` = Group DM) observed from Gateway `READY` / `CHANNEL_CREATE`.
pub fn record_channel_type(channel_id: u64, ch_type: u8) {
    if channel_id != 0 && (ch_type == 1 || ch_type == 3) {
        if let Ok(mut map) = ch_types().lock() {
            if map.len() > 2048 {
                map.clear();
            }
            map.insert(channel_id, ch_type);
        }
    }
}

/// Scans a `READY` JSON payload's `private_channels` array to populate DM vs Group DM types.
pub fn ingest_ready_private_channels(json: &str) {
    let Some(pc_idx) = json.find("\"private_channels\"") else {
        return;
    };
    let slice = &json[pc_idx..];
    let Some(arr_start) = slice.find('[') else {
        return;
    };
    let mut pos = arr_start + 1;
    let bytes = slice.as_bytes();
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
                            let obj = &slice[st..=pos];
                            if let (Some(id), Some(tp)) =
                                (extract_u64_field(obj, "id"), extract_u8_field(obj, "type"))
                            {
                                record_channel_type(id, tp);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        pos += 1;
    }
}

fn extract_u64_field(json: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let rest = json[pos + needle.len()..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if end == 0 {
        return None;
    }
    rest[..end].parse::<u64>().ok()
}

fn extract_u8_field(json: &str, key: &str) -> Option<u8> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let rest = json[pos + needle.len()..].trim_start().strip_prefix(':')?.trim_start();
    let end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if end == 0 {
        return None;
    }
    rest[..end].parse::<u8>().ok()
}

#[derive(Clone, Copy, Debug)]
pub struct SilentCallStats {
    pub hooks_active: u32,
    pub hooks_total: u32,
    pub silenced_calls: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedSilentCall {
    pub ring_call_rva: Option<u32>,
}

pub fn stats_snapshot() -> SilentCallStats {
    SilentCallStats {
        hooks_active: HOOKS_ACTIVE.load(Ordering::Relaxed),
        hooks_total: 1,
        silenced_calls: SILENCED_CALLS.load(Ordering::Relaxed),
    }
}

pub fn should_silence_channel(channel_id: u64, cfg: &config::LeetcordConfig) -> bool {
    if !cfg.silent_call_enabled || crate::is_critical_update_locked() {
        return false;
    }
    let ch_type = ch_types()
        .lock()
        .ok()
        .and_then(|m| m.get(&channel_id).copied());
    match ch_type {
        Some(1) => cfg.silent_call_dm,
        Some(3) => cfg.silent_call_group,
        // If READY wasn't seen yet (hot-attach), honor whichever scope is active
        _ => cfg.silent_call_group || cfg.silent_call_dm,
    }
}

unsafe extern "C" fn detour_ring_call(
    client: *const u8,
    channel_id: u64,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) {
    crate::plugins::follow_user::observe_client_arc(client);

    let cfg = config::get();
    if should_silence_channel(channel_id, &cfg) {
        SILENCED_CALLS.fetch_add(1, Ordering::Relaxed);
        crate::log_line(&format!(
            "[silent_call] Silenced automatic call ring for channel {channel_id}"
        ));
        return;
    }

    let orig: FnRingCall = std::mem::transmute(ORIG_RING_CALL.load(Ordering::Acquire));
    orig(client, channel_id, a3, a4, a5, a6);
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

fn resolve_vtable_spawner(pe: &PeView, poll_rva: u32) -> Option<u32> {
    let poll_va = (pe.image_base + poll_rva as u64).to_le_bytes();
    let vt_off = find_subslice(pe.rdata, &poll_va)?;
    if vt_off < 0x18 {
        return None;
    }
    let vt_start = pe.rdata_rva + (vt_off - 0x18) as u32;
    let poll_off = poll_rva.saturating_sub(pe.text_rva) as usize;
    let fast_lo = poll_off.saturating_sub(0x20_0000);
    let fast_hi = (poll_off + 0x80_0000).min(pe.text.len());
    let mut leas = find_lea_to_rva(pe, vt_start, fast_lo, fast_hi);
    if leas.is_empty() {
        leas = find_lea_to_rva(pe, vt_start, 0, pe.text.len());
    }
    for lea_rva in leas {
        if let Some((fb, fe)) = pe.enclosing_function(lea_rva) {
            if (250..4000).contains(&(fe - fb)) {
                return Some(fb);
            }
        }
    }
    None
}

pub fn verify_signatures(pe: &PeView) -> ResolvedSilentCall {
    // 1. Locate `\x0a/channels/\xc0\x0a/call/ring\0` -> request builder (`0xa421481` on Stable 2.0)
    const TPL: &[u8] = b"\x0a/channels/\xc0\x0a/call/ring\0";
    let Some(off) = find_subslice(pe.rdata, TPL) else {
        return ResolvedSilentCall { ring_call_rva: None };
    };
    let tpl_rva = pe.rdata_rva + off as u32;

    let mut req_builder_rva = None;
    for lea_rva in find_lea_to_rva(pe, tpl_rva, 0, pe.text.len()) {
        if let Some((fb, fe)) = pe.enclosing_function(lea_rva) {
            if (200..2000).contains(&(fe - fb)) {
                req_builder_rva = Some(fb);
                break;
            }
        }
    }
    let Some(builder) = req_builder_rva else {
        return ResolvedSilentCall { ring_call_rva: None };
    };

    // 2. Find tiny `recipients = None` wrapper (`len <= 64`, `0xa421a9d` on Stable 2.0) -> `Future::poll`
    let callers = find_callers(pe, builder);
    let mut poll_candidates: Vec<u32> = Vec::new();
    for (fb, fe) in &callers {
        let flen = fe - fb;
        if flen <= 64 {
            for (pfb, pfe) in find_callers(pe, *fb) {
                if (300..3000).contains(&(pfe - pfb)) {
                    poll_candidates.push(pfb);
                }
            }
        }
    }
    // Fallback if wrapper was inlined in a build
    if poll_candidates.is_empty() {
        for (fb, fe) in &callers {
            if (300..3000).contains(&(fe - fb)) {
                poll_candidates.push(*fb);
            }
        }
    }

    // 3. Follow `Future::poll` -> `.rdata` vtable `- 0x18` -> `Client::ring_call`
    for poll_rva in poll_candidates {
        if let Some(rc) = resolve_vtable_spawner(pe, poll_rva) {
            return ResolvedSilentCall {
                ring_call_rva: Some(rc),
            };
        }
    }

    ResolvedSilentCall { ring_call_rva: None }
}

pub fn init(base: usize, pe: &PeView) {
    let res = verify_signatures(pe);
    if let Some(rva) = res.ring_call_rva {
        let addr = base + rva as usize;
        match unsafe { detour::install_hook(addr, detour_ring_call as *const () as usize) } {
            Ok(h) => {
                ORIG_RING_CALL.store(h.trampoline, Ordering::Release);
                HOOKS_ACTIVE.store(1, Ordering::Release);
                crate::log_line(&format!(
                    "[silent_call] Hooked Client::ring_call @ 0x{addr:x} (rva=0x{rva:x}, stolen={}B)",
                    h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[silent_call] ERROR hooking Client::ring_call: {e}"
            )),
        }
    } else {
        crate::log_line("[silent_call] WARN: failed to resolve Client::ring_call");
    }
}
