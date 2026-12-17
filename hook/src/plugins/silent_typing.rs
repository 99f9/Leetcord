//! Leetcord Built-in Plugin: Silent Typing
//!
//! Blocks outgoing `POST /channels/{id}/typing` requests by hooking Discord Phoenix's
//! `Client::send_typing` directly (zero network call, zero leaked futures), and optionally
//! drops incoming `TYPING_START` Gateway events to hide other users' typing indicators.
//!
//! Works across Official Discord Phoenix 2.0 (Stable & Canary) and Legacy Beta 0.1 with
//! zero hardcoded RVAs.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::config::{self, LeetcordConfig};
use crate::detour;
use crate::offsets::PeView;

#[repr(C)]
struct DispatchEvent {
    name_ptr: *const u8,
    name_len: usize,
    json_ptr: *const u8,
    json_len: usize,
}

type FnSendTyping = unsafe extern "C" fn(
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
);

type FnDispatchHandler = unsafe extern "C" fn(
    out: *mut u8,
    state: *mut u8,
    event: *const DispatchEvent,
    change_set: *mut u8,
) -> *mut u8;

static ORIG_SEND_TYPING: AtomicUsize = AtomicUsize::new(0);
static ORIG_TYPING_START: AtomicUsize = AtomicUsize::new(0);
/// Which argument holds `channel_id: u64`: `3` (`r8`, Phoenix 2.0) or `2` (`rdx`, Beta 0.1).
static CHAN_ARG_IDX: AtomicU32 = AtomicU32::new(3);

static HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static BLOCKED_OUTGOING: AtomicU64 = AtomicU64::new(0);
static BLOCKED_INCOMING: AtomicU64 = AtomicU64::new(0);
static LAST_CHANNEL_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
pub struct SilentTypingStats {
    pub hooks_active: u32,
    pub hooks_total: u32,
    pub blocked_outgoing: u64,
    pub blocked_incoming: u64,
    pub last_channel_id: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedSilentTyping {
    pub send_typing_rva: Option<u32>,
    pub chan_arg_idx: u32,
    pub typing_start_rva: Option<u32>,
}

pub fn stats_snapshot() -> SilentTypingStats {
    SilentTypingStats {
        hooks_active: HOOKS_ACTIVE.load(Ordering::Relaxed),
        hooks_total: 2,
        blocked_outgoing: BLOCKED_OUTGOING.load(Ordering::Relaxed),
        blocked_incoming: BLOCKED_INCOMING.load(Ordering::Relaxed),
        last_channel_id: LAST_CHANNEL_ID.load(Ordering::Relaxed),
    }
}

/// Returns `true` if outgoing typing indicator should be suppressed for `channel_id`.
pub fn should_block_channel(channel_id: u64, cfg: &LeetcordConfig) -> bool {
    if !cfg.silent_typing_enabled || crate::is_critical_update_locked() {
        return false;
    }
    let listed = if channel_id != 0 && !cfg.silent_typing_channels.is_empty() {
        let id_str = channel_id.to_string();
        config::id_in_csv(&cfg.silent_typing_channels, &id_str)
    } else {
        false
    };
    if cfg.silent_typing_default_hidden {
        !listed
    } else {
        listed
    }
}

/// Toggles `channel_id` inside `silent_typing_channels` (CSV) and returns whether it is now listed.
pub fn toggle_channel_in_list(channel_id: u64) -> Option<bool> {
    if channel_id == 0 {
        return None;
    }
    let needle = channel_id.to_string();
    let mut now_listed = false;
    let _ = config::update(|c| {
        let mut ids: Vec<String> = c
            .silent_typing_channels
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(pos) = ids.iter().position(|s| s == &needle) {
            ids.remove(pos);
            now_listed = false;
        } else {
            ids.push(needle.clone());
            now_listed = true;
        }
        c.silent_typing_channels = ids.join(",");
    });
    Some(now_listed)
}

unsafe extern "C" fn detour_send_typing(
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) {
    crate::plugins::follow_user::observe_client_arc(a1 as *const u8);

    let ch_id = if CHAN_ARG_IDX.load(Ordering::Relaxed) == 2 {
        a2 as u64
    } else {
        a3 as u64
    };
    if ch_id != 0 {
        LAST_CHANNEL_ID.store(ch_id, Ordering::Relaxed);
    }

    let cfg = config::get();
    if should_block_channel(ch_id, &cfg) {
        BLOCKED_OUTGOING.fetch_add(1, Ordering::Relaxed);
        return;
    }

    let orig: FnSendTyping = std::mem::transmute(ORIG_SEND_TYPING.load(Ordering::Acquire));
    orig(a1, a2, a3, a4, a5, a6);
}

unsafe extern "C" fn detour_typing_start(
    out: *mut u8,
    state: *mut u8,
    event: *const DispatchEvent,
    change_set: *mut u8,
) -> *mut u8 {
    let cfg = config::get();
    if cfg.silent_typing_enabled
        && cfg.silent_typing_hide_others
        && !crate::is_critical_update_locked()
    {
        BLOCKED_INCOMING.fetch_add(1, Ordering::Relaxed);
        if !out.is_null() {
            *(out as *mut i64) = -2;
        }
        return out;
    }

    let orig: FnDispatchHandler = std::mem::transmute(ORIG_TYPING_START.load(Ordering::Acquire));
    orig(out, state, event, change_set)
}

// ============================================================================
// Auto-Resolver (Zero Hardcoded RVAs across Stable 2.0, Canary 2.0, Beta 0.1)
// ============================================================================

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn find_lea_to_rva_in_range(pe: &PeView, target_rva: u32, start: usize, end: usize) -> Vec<u32> {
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

fn resolve_send_typing(pe: &PeView) -> Option<(u32, u32)> {
    // 1. Locate Rust format template `\x0a/channels/\xc0\x07/typing\0` in `.rdata`
    const TPL: &[u8] = b"\x0a/channels/\xc0\x07/typing\0";
    let mut search_from = 0usize;
    let mut poll_rva = None;

    while let Some(rel) = find_subslice(&pe.rdata[search_from..], TPL) {
        let abs = search_from + rel;
        let tpl_rva = pe.rdata_rva + abs as u32;
        for lea_rva in find_lea_to_rva_in_range(pe, tpl_rva, 0, pe.text.len()) {
            if let Some((fb, fe)) = pe.enclosing_function(lea_rva) {
                let flen = fe - fb;
                if (512..10_000).contains(&flen) {
                    poll_rva = Some(fb);
                    break;
                }
            }
        }
        if poll_rva.is_some() {
            break;
        }
        search_from = abs + TPL.len();
    }

    let poll_fn = poll_rva?;
    let poll_va = (pe.image_base + poll_fn as u64).to_le_bytes();

    // 2. Find `SendTypingFuture` vtable in `.rdata` (poll ptr sits at vtable + 0x18)
    let vt_poll_off = find_subslice(pe.rdata, &poll_va)?;
    if vt_poll_off < 0x18 {
        return None;
    }
    let vt_start_rva = pe.rdata_rva + (vt_poll_off - 0x18) as u32;

    // 3. Find `Client::send_typing` referencing `vt_start_rva` (check nearby window first for <2ms speed)
    let poll_off = poll_fn.saturating_sub(pe.text_rva) as usize;
    let fast_lo = poll_off.saturating_sub(0x20_0000);
    let fast_hi = (poll_off + 0x80_0000).min(pe.text.len());
    let mut leas = find_lea_to_rva_in_range(pe, vt_start_rva, fast_lo, fast_hi);
    if leas.is_empty() {
        leas = find_lea_to_rva_in_range(pe, vt_start_rva, 0, pe.text.len());
    }

    for lea_rva in leas {
        if let Some((fb, fe)) = pe.enclosing_function(lea_rva) {
            if (200..4000).contains(&(fe - fb)) {
                // Detect whether `channel_id` comes in `r8` (`4C 89 C7` = mov rdi, r8 -> 2.0)
                // or `rdx` (`48 89 D7` = mov rdi, rdx -> Beta 0.1).
                let chan_idx = pe
                    .text_slice(fb, 64)
                    .map(|b| {
                        if find_subslice(b, &[0x48, 0x89, 0xD7]).is_some()
                            && find_subslice(b, &[0x4C, 0x89, 0xC7]).is_none()
                        {
                            2u32
                        } else {
                            3u32
                        }
                    })
                    .unwrap_or(3);
                return Some((fb, chan_idx));
            }
        }
    }
    None
}

fn resolve_typing_start(pe: &PeView) -> Option<u32> {
    let rbytes = pe.rdata;
    let base = pe.image_base;
    let text_lo = base + pe.text_rva as u64;
    let text_hi = text_lo + pe.text.len() as u64;
    let rdata_lo = base + pe.rdata_rva as u64;
    let rdata_hi = rdata_lo + pe.rdata.len() as u64;

    let mut off = 0usize;
    while off + 24 <= rbytes.len() {
        let len = u64::from_le_bytes(rbytes[off + 8..off + 16].try_into().unwrap());
        if len == 12 {
            let ptr_va = u64::from_le_bytes(rbytes[off..off + 8].try_into().unwrap());
            let fn_va = u64::from_le_bytes(rbytes[off + 16..off + 24].try_into().unwrap());
            if ptr_va >= rdata_lo
                && ptr_va + 12 <= rdata_hi
                && fn_va >= text_lo
                && fn_va + 32 < text_hi
            {
                let s_off = (ptr_va - rdata_lo) as usize;
                if &rbytes[s_off..s_off + 12] == b"TYPING_START" {
                    return Some((fn_va - base) as u32);
                }
            }
        }
        off += 8;
    }
    None
}

pub fn verify_signatures(pe: &PeView) -> ResolvedSilentTyping {
    let (send_typing_rva, chan_arg_idx) = match resolve_send_typing(pe) {
        Some((rva, idx)) => (Some(rva), idx),
        None => (None, 3),
    };
    let typing_start_rva = resolve_typing_start(pe);
    ResolvedSilentTyping {
        send_typing_rva,
        chan_arg_idx,
        typing_start_rva,
    }
}

pub fn init(base: usize, pe: &PeView) {
    let res = verify_signatures(pe);
    CHAN_ARG_IDX.store(res.chan_arg_idx, Ordering::Release);

    let mut active = 0u32;

    if let Some(rva) = res.send_typing_rva {
        let addr = base + rva as usize;
        match unsafe { detour::install_hook(addr, detour_send_typing as *const () as usize) } {
            Ok(h) => {
                ORIG_SEND_TYPING.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[silent_typing] Hooked Client::send_typing @ 0x{addr:x} (rva=0x{rva:x}, chan_arg={}, stolen={}B)",
                    res.chan_arg_idx, h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[silent_typing] ERROR hooking Client::send_typing: {e}"
            )),
        }
    } else {
        crate::log_line("[silent_typing] WARN: failed to resolve Client::send_typing");
    }

    if let Some(rva) = res.typing_start_rva {
        let addr = base + rva as usize;
        match unsafe { detour::install_hook(addr, detour_typing_start as *const () as usize) } {
            Ok(h) => {
                ORIG_TYPING_START.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[silent_typing] Hooked TYPING_START        @ 0x{addr:x} (rva=0x{rva:x}, stolen={}B)",
                    h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[silent_typing] ERROR hooking TYPING_START: {e}"
            )),
        }
    } else {
        crate::log_line("[silent_typing] WARN: failed to resolve TYPING_START");
    }

    HOOKS_ACTIVE.store(active, Ordering::Release);
    crate::log_line(&format!("[silent_typing] Ready: {active}/2 hooks active."));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_rules_respect_default_hidden_and_exceptions() {
        let mut cfg = LeetcordConfig::default();
        cfg.silent_typing_enabled = true;
        cfg.silent_typing_default_hidden = true;
        cfg.silent_typing_channels = "111,222".into();

        // Hidden by default -> 111 is excluded (shown), 333 is hidden
        assert!(!should_block_channel(111, &cfg));
        assert!(!should_block_channel(222, &cfg));
        assert!(should_block_channel(333, &cfg));

        // Shown by default -> only listed channels are hidden
        cfg.silent_typing_default_hidden = false;
        assert!(should_block_channel(111, &cfg));
        assert!(!should_block_channel(333, &cfg));

        // Plugin disabled -> never blocks
        cfg.silent_typing_enabled = false;
        assert!(!should_block_channel(111, &cfg));
    }
}
