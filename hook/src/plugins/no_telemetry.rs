//! Leetcord Built-in Plugin: No Telemetry
//!
//! Blocks Discord Phoenix's telemetry & reporting pipelines cleanly in RAM (zero disk patching,
//! zero memory leaks, live toggleable):
//!   1. `POST /science` (batch loop & direct flush futures) — returns `Poll::Ready(Ok(()))` so
//!      queued analytics batches are cleared without sending any HTTP request.
//!   2. `POST /metrics/v2` (`Client::flush_metrics_v2`) — returns immediately (void).
//!   3. Sentry (`application/x-sentry-envelope` request builder) — returns `Option::None (-2)` so
//!      `sentry-core`'s envelope sender drops the envelope cleanly without network traffic.
//!
//! Works across Official Discord Phoenix 2.0 (Stable & Canary) and Legacy Beta 0.1 with
//! zero hardcoded RVAs.

use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::config;
use crate::detour;
use crate::offsets::PeView;

type FnScienceBatchPoll = unsafe extern "C" fn(out: *mut u8, this: *mut u8, cx: *mut u8) -> *mut u8;
type FnScienceDirectPoll = unsafe extern "C" fn(this: *mut u8, cx: *mut u8) -> u8;
type FnFlushMetricsV2 = unsafe extern "C" fn(client: *const u8);
type FnSentryBuildReq = unsafe extern "C" fn(
    out: *mut u8,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) -> *mut u8;

static ORIG_SCIENCE_BATCH: AtomicUsize = AtomicUsize::new(0);
static ORIG_SCIENCE_DIRECT: AtomicUsize = AtomicUsize::new(0);
static ORIG_FLUSH_METRICS: AtomicUsize = AtomicUsize::new(0);
static ORIG_SENTRY_ENVELOPE: AtomicUsize = AtomicUsize::new(0);

static SCIENCE_BATCH_STATE_OFF: AtomicU32 = AtomicU32::new(0);
static SCIENCE_DIRECT_STATE_OFF: AtomicU32 = AtomicU32::new(0);

static HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static HOOKS_TOTAL: AtomicU32 = AtomicU32::new(3);
static BLOCKED_SCIENCE: AtomicU64 = AtomicU64::new(0);
static BLOCKED_METRICS: AtomicU64 = AtomicU64::new(0);
static BLOCKED_SENTRY: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
pub struct NoTelemetryStats {
    pub hooks_active: u32,
    pub hooks_total: u32,
    pub blocked_science: u64,
    pub blocked_metrics: u64,
    pub blocked_sentry: u64,
}

impl NoTelemetryStats {
    pub fn total_blocked(&self) -> u64 {
        self.blocked_science + self.blocked_metrics + self.blocked_sentry
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedNoTelemetry {
    pub science_batch_rva: Option<u32>,
    pub science_batch_state_off: u32,
    pub science_direct_rva: Option<u32>,
    pub science_direct_state_off: u32,
    pub flush_metrics_rva: Option<u32>,
    pub sentry_envelope_rva: Option<u32>,
}

pub fn stats_snapshot() -> NoTelemetryStats {
    NoTelemetryStats {
        hooks_active: HOOKS_ACTIVE.load(Ordering::Relaxed),
        hooks_total: HOOKS_TOTAL.load(Ordering::Relaxed),
        blocked_science: BLOCKED_SCIENCE.load(Ordering::Relaxed),
        blocked_metrics: BLOCKED_METRICS.load(Ordering::Relaxed),
        blocked_sentry: BLOCKED_SENTRY.load(Ordering::Relaxed),
    }
}

// ============================================================================
// Detours
// ============================================================================

/// Intercepts `POST /science` batch future (`Poll<Result<(), Error>>` via sret `out`).
/// Returning `*(out as *mut i64) = -1` (`Poll::Ready(Ok(()))`) lets Discord's science loop clear
/// the queued batch immediately without making any HTTP request or entering retry backoff.
unsafe extern "C" fn detour_science_batch(
    out: *mut u8,
    this: *mut u8,
    cx: *mut u8,
) -> *mut u8 {
    let cfg = config::get();
    if cfg.no_telemetry_enabled
        && cfg.no_telemetry_block_science
        && !crate::is_critical_update_locked()
    {
        BLOCKED_SCIENCE.fetch_add(1, Ordering::Relaxed);
        if !out.is_null() {
            ptr::write_unaligned(out as *mut i64, -1); // Poll::Ready(Ok(()))
            ptr::write_unaligned(out.add(8) as *mut u64, 0);
            ptr::write_unaligned(out.add(16) as *mut u64, 0);
        }
        let st_off = SCIENCE_BATCH_STATE_OFF.load(Ordering::Relaxed) as usize;
        if !this.is_null() && st_off != 0 {
            *this.add(st_off) = 1; // Completed
        }
        return out;
    }

    let orig: FnScienceBatchPoll = std::mem::transmute(ORIG_SCIENCE_BATCH.load(Ordering::Acquire));
    orig(out, this, cx)
}

/// Intercepts direct `POST /science` future (`Poll<bool>` in `al`: `0` = Ready(Ok), `2` = Pending).
unsafe extern "C" fn detour_science_direct(this: *mut u8, cx: *mut u8) -> u8 {
    let cfg = config::get();
    if cfg.no_telemetry_enabled
        && cfg.no_telemetry_block_science
        && !crate::is_critical_update_locked()
    {
        BLOCKED_SCIENCE.fetch_add(1, Ordering::Relaxed);
        let st_off = SCIENCE_DIRECT_STATE_OFF.load(Ordering::Relaxed) as usize;
        if !this.is_null() && st_off != 0 {
            *this.add(st_off) = 1; // Completed
        }
        return 0; // Poll::Ready(Ok(()))
    }

    let orig: FnScienceDirectPoll =
        std::mem::transmute(ORIG_SCIENCE_DIRECT.load(Ordering::Acquire));
    orig(this, cx)
}

/// Intercepts `Client::flush_metrics_v2(&self)` (`POST /metrics/v2`, pure void).
unsafe extern "C" fn detour_flush_metrics(client: *const u8) {
    crate::plugins::follow_user::observe_client_arc(client);

    let cfg = config::get();
    if cfg.no_telemetry_enabled
        && cfg.no_telemetry_block_metrics
        && !crate::is_critical_update_locked()
    {
        BLOCKED_METRICS.fetch_add(1, Ordering::Relaxed);
        return;
    }

    let orig: FnFlushMetricsV2 = std::mem::transmute(ORIG_FLUSH_METRICS.load(Ordering::Acquire));
    orig(client);
}

/// Intercepts `sentry-core`'s `application/x-sentry-envelope` request builder.
/// Returning `Option::None` (`*(out as *mut i64) = -2`) causes `envelope_sender` to skip the
/// HTTP request and drop the envelope cleanly with zero leaks.
unsafe extern "C" fn detour_sentry_envelope(
    out: *mut u8,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) -> *mut u8 {
    let cfg = config::get();
    if cfg.no_telemetry_enabled
        && cfg.no_telemetry_block_sentry
        && !crate::is_critical_update_locked()
    {
        BLOCKED_SENTRY.fetch_add(1, Ordering::Relaxed);
        if !out.is_null() {
            ptr::write_unaligned(out as *mut i64, -2); // Option::None
        }
        return out;
    }

    let orig: FnSentryBuildReq = std::mem::transmute(ORIG_SENTRY_ENVELOPE.load(Ordering::Acquire));
    orig(out, a2, a3, a4, a5, a6)
}

// ============================================================================
// Auto-Resolver (Single-Pass `.text` LEA Scan — Zero Hardcoded RVAs)
// ============================================================================

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn find_all_subslice(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    if needle.is_empty() || haystack.len() < needle.len() {
        return out;
    }
    let mut pos = 0usize;
    while let Some(rel) = find_subslice(&haystack[pos..], needle) {
        let abs = pos + rel;
        out.push(abs);
        pos = abs + 1;
    }
    out
}

fn find_leas_for_targets(pe: &PeView, targets: &[u32], lo: usize, hi: usize) -> Vec<(u32, u32)> {
    if targets.is_empty() {
        return Vec::new();
    }
    let text = pe.text;
    let end = hi.min(text.len()).saturating_sub(7);
    let mut hits = Vec::new();
    let mut i = lo;
    while i < end {
        let b = text[i];
        if (b == 0x48 || b == 0x4C) && text[i + 1] == 0x8D && (text[i + 2] & 0xC7) == 5 {
            let disp = i32::from_le_bytes([text[i + 3], text[i + 4], text[i + 5], text[i + 6]]);
            let tgt = pe
                .text_rva
                .wrapping_add(i as u32)
                .wrapping_add(7)
                .wrapping_add(disp as u32);
            if targets.contains(&tgt) {
                hits.push((pe.text_rva + i as u32, tgt));
            }
            i += 7;
        } else {
            i += 1;
        }
    }
    hits
}

/// Extracts `state_off` from `0F B6 82 <off:u32>` (`movzx eax, byte ptr [rdx + off]`) in prologue.
fn extract_rdx_state_off(code: &[u8]) -> u32 {
    for w in code.windows(7) {
        if w[0] == 0x0F && w[1] == 0xB6 && w[2] == 0x82 {
            let off = u32::from_le_bytes([w[3], w[4], w[5], w[6]]);
            if (0x10..=0x400).contains(&off) {
                return off;
            }
        }
    }
    0
}

/// Extracts `state_off` from `C6 80 <off:u32> 01 31 C0` (`mov byte ptr [rax + off], 1; xor eax, eax`)
/// right before the function's epilogue `ret`.
fn extract_direct_state_off(code: &[u8]) -> u32 {
    for w in code.windows(9) {
        if w[0] == 0xC6 && w[1] == 0x80 && w[6] == 0x01 && w[7] == 0x31 && w[8] == 0xC0 {
            let off = u32::from_le_bytes([w[2], w[3], w[4], w[5]]);
            if (0x10..=0x400).contains(&off) {
                return off;
            }
        }
    }
    0
}

pub fn verify_signatures(pe: &PeView) -> ResolvedNoTelemetry {
    // Collect `.rdata` anchor RVAs for ONE combined `.text` LEA pass:
    //  - `POST/science` (finds `science_batch_poll` & optionally `science_direct_poll`)
    //  - `/science` after `routes\science.rs` or `x-science` (finds `science_direct_poll` on Stable 2.0)
    //  - `/metrics/v2` (finds `MetricsFuture::poll` -> vtable -> `Client::flush_metrics_v2`)
    //  - `application/x-sentry-envelope` (finds `sentry_envelope` request builder)
    let metrics_rva = find_subslice(pe.rdata, b"/metrics/v2").map(|o| pe.rdata_rva + o as u32);
    let sentry_rva =
        find_subslice(pe.rdata, b"application/x-sentry-envelope").map(|o| pe.rdata_rva + o as u32);
    let science_post_rvas: Vec<u32> = find_all_subslice(pe.rdata, b"POST/science")
        .into_iter()
        .map(|o| pe.rdata_rva + o as u32)
        .collect();
    let science_slash_rvas: Vec<u32> = find_all_subslice(pe.rdata, b"/science")
        .into_iter()
        .map(|o| pe.rdata_rva + o as u32)
        .collect();

    let mut targets: Vec<u32> = Vec::new();
    if let Some(r) = metrics_rva {
        targets.push(r);
    }
    if let Some(r) = sentry_rva {
        targets.push(r);
    }
    for &r in &science_post_rvas {
        if !targets.contains(&r) {
            targets.push(r);
        }
    }
    for &r in &science_slash_rvas {
        if !targets.contains(&r) {
            targets.push(r);
        }
    }

    let hits = find_leas_for_targets(pe, &targets, 0, pe.text.len());

    let mut metrics_poll_rva: Option<u32> = None;
    let mut sentry_envelope_rva: Option<u32> = None;
    let mut science_batch_rva: Option<u32> = None;
    let mut science_batch_state_off = 0u32;
    let mut science_direct_rva: Option<u32> = None;
    let mut science_direct_state_off = 0u32;

    let mut seen_sci: Vec<u32> = Vec::new();
    for (lea_rva, tgt) in hits {
        let Some((fb, fe)) = pe.enclosing_function(lea_rva) else {
            continue;
        };
        let flen = fe - fb;

        if metrics_rva == Some(tgt) && metrics_poll_rva.is_none() && (400..5000).contains(&flen) {
            metrics_poll_rva = Some(fb);
        } else if sentry_rva == Some(tgt)
            && sentry_envelope_rva.is_none()
            && (200..3000).contains(&flen)
        {
            sentry_envelope_rva = Some(fb);
        } else if (science_post_rvas.contains(&tgt) || science_slash_rvas.contains(&tgt))
            && (3500..12_000).contains(&flen)
            && !seen_sci.contains(&fb)
        {
            seen_sci.push(fb);
            if let Some(body) = pe.text_slice(fb, flen as usize) {
                let prol = &body[..body.len().min(96)];
                let rdx_off = extract_rdx_state_off(prol);
                if rdx_off != 0 && science_batch_rva.is_none() {
                    science_batch_rva = Some(fb);
                    science_batch_state_off = rdx_off;
                } else if rdx_off == 0 && science_direct_rva.is_none() {
                    let dir_off = extract_direct_state_off(body);
                    if dir_off != 0 {
                        science_direct_rva = Some(fb);
                        science_direct_state_off = dir_off;
                    }
                }
            }
        }
    }

    // Follow `MetricsFuture::poll` -> `.rdata` vtable (`- 0x18`) -> `Client::flush_metrics_v2`
    let mut flush_metrics_rva: Option<u32> = None;
    if let Some(poll_fn) = metrics_poll_rva {
        let poll_va = (pe.image_base + poll_fn as u64).to_le_bytes();
        if let Some(vt_off) = find_subslice(pe.rdata, &poll_va) {
            if vt_off >= 0x18 {
                let vt_start = pe.rdata_rva + (vt_off - 0x18) as u32;
                let poll_text_off = poll_fn.saturating_sub(pe.text_rva) as usize;
                let fast_lo = poll_text_off.saturating_sub(0x20_0000);
                let fast_hi = (poll_text_off + 0x80_0000).min(pe.text.len());
                let mut vhits = find_leas_for_targets(pe, &[vt_start], fast_lo, fast_hi);
                if vhits.is_empty() {
                    vhits = find_leas_for_targets(pe, &[vt_start], 0, pe.text.len());
                }
                for (lea_rva, _) in vhits {
                    if let Some((fb, fe)) = pe.enclosing_function(lea_rva) {
                        if (400..5000).contains(&(fe - fb)) {
                            flush_metrics_rva = Some(fb);
                            break;
                        }
                    }
                }
            }
        }
    }

    ResolvedNoTelemetry {
        science_batch_rva,
        science_batch_state_off,
        science_direct_rva,
        science_direct_state_off,
        flush_metrics_rva,
        sentry_envelope_rva,
    }
}

pub fn init(base: usize, pe: &PeView) {
    let res = verify_signatures(pe);
    SCIENCE_BATCH_STATE_OFF.store(res.science_batch_state_off, Ordering::Release);
    SCIENCE_DIRECT_STATE_OFF.store(res.science_direct_state_off, Ordering::Release);

    let mut active = 0u32;
    let total = 3 + u32::from(res.science_direct_rva.is_some());
    HOOKS_TOTAL.store(total, Ordering::Release);

    if let Some(rva) = res.science_batch_rva {
        let addr = base + rva as usize;
        match unsafe { detour::install_hook(addr, detour_science_batch as *const () as usize) } {
            Ok(h) => {
                ORIG_SCIENCE_BATCH.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[no_telemetry] Hooked science_batch_poll  @ 0x{addr:x} (rva=0x{rva:x}, state=+0x{:x}, stolen={}B)",
                    res.science_batch_state_off, h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[no_telemetry] ERROR hooking science_batch_poll: {e}"
            )),
        }
    } else {
        crate::log_line("[no_telemetry] WARN: failed to resolve science_batch_poll");
    }

    if let Some(rva) = res.science_direct_rva {
        let addr = base + rva as usize;
        match unsafe { detour::install_hook(addr, detour_science_direct as *const () as usize) } {
            Ok(h) => {
                ORIG_SCIENCE_DIRECT.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[no_telemetry] Hooked science_direct_poll @ 0x{addr:x} (rva=0x{rva:x}, state=+0x{:x}, stolen={}B)",
                    res.science_direct_state_off, h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[no_telemetry] ERROR hooking science_direct_poll: {e}"
            )),
        }
    }

    if let Some(rva) = res.flush_metrics_rva {
        let addr = base + rva as usize;
        match unsafe { detour::install_hook(addr, detour_flush_metrics as *const () as usize) } {
            Ok(h) => {
                ORIG_FLUSH_METRICS.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[no_telemetry] Hooked flush_metrics_v2    @ 0x{addr:x} (rva=0x{rva:x}, stolen={}B)",
                    h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[no_telemetry] ERROR hooking flush_metrics_v2: {e}"
            )),
        }
    } else {
        crate::log_line("[no_telemetry] WARN: failed to resolve flush_metrics_v2");
    }

    if let Some(rva) = res.sentry_envelope_rva {
        let addr = base + rva as usize;
        match unsafe { detour::install_hook(addr, detour_sentry_envelope as *const () as usize) } {
            Ok(h) => {
                ORIG_SENTRY_ENVELOPE.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[no_telemetry] Hooked sentry_envelope     @ 0x{addr:x} (rva=0x{rva:x}, stolen={}B)",
                    h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[no_telemetry] ERROR hooking sentry_envelope: {e}"
            )),
        }
    } else {
        crate::log_line("[no_telemetry] WARN: failed to resolve sentry_envelope");
    }

    HOOKS_ACTIVE.store(active, Ordering::Release);
    crate::log_line(&format!("[no_telemetry] Ready: {active}/{total} hooks active."));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_offset_extractors_match_expected_opcodes() {
        let batch_prol = [0x48, 0x89, 0x8D, 0x60, 0x0A, 0x00, 0x00, 0x0F, 0xB6, 0x82, 0xA0, 0x00, 0x00, 0x00];
        assert_eq!(extract_rdx_state_off(&batch_prol), 0xA0);

        let direct_epil = [0x48, 0x8B, 0x85, 0x48, 0x0B, 0x00, 0x00, 0xC6, 0x80, 0x20, 0x01, 0x00, 0x00, 0x01, 0x31, 0xC0];
        assert_eq!(extract_direct_state_off(&direct_epil), 0x120);
    }
}
