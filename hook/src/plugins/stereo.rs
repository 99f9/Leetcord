//! Leetcord Built-in Plugin: Phoenix Stereo (510 kbps Fullband CELT + dB Booster)
//!
//! Clean rewrite of the 9-hook Discord Phoenix stereo audio pipeline directly inside
//! Leetcord (no separate overlay window — controlled natively from Leetcord's GPUI Plugin Hub).
//!
//! Hooks:
//!   1. `AudioDeviceManager::open_device`   -> forces `capture_format.channels` (+0x74c) 1 -> 2
//!   2. `AudioDeviceManager::reopen_device` -> forces `capture_format.channels` (+0x74c) 1 -> 2
//!   3. `Conn::set_codecs`                  -> forces `selection.stereo_send = true` (+0x58)
//!   4. `OpusEncoder::new`                  -> guarantees stereo (2ch + OPUS_APPLICATION_AUDIO)
//!   5. `opus_encoder_create`               -> applies 510k / CBR / CELT / Music / Fullband / DTX / C10 / 24-bit
//!   6. `opus_encoder_ctl`                  -> blocks runtime downgrades of stereo/bitrate/mode ctls
//!   7. `VoiceProcessingStage::configure`   -> forces `multi_channel_capture = true` (+0x67b)
//!   8. `AudioProcessing::process_capture`  -> preserves true L/R separation if APM/Krisp collapses stereo
//!   9. `opus_encode_float`                 -> live mid-call CTL re-apply, soft-limited dB booster, L/R telemetry

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::config::LeetcordConfig;
use crate::detour;
use crate::offsets::PeView;
use crate::plugins::scan_aob;
use crate::plugins::stereo_dsp::{DspState, HotDspConfig};

// ============================================================================
// libopus 1.5.2 Encoder CTL Constants
// ============================================================================

mod opus {
    pub const OPUS_SET_BITRATE: i32 = 4002;
    pub const OPUS_SET_MAX_BANDWIDTH: i32 = 4004;
    pub const OPUS_SET_VBR: i32 = 4006;
    pub const OPUS_SET_BANDWIDTH: i32 = 4008;
    pub const OPUS_SET_COMPLEXITY: i32 = 4010;
    pub const OPUS_SET_INBAND_FEC: i32 = 4012;
    pub const OPUS_SET_DTX: i32 = 4016;
    pub const OPUS_SET_VBR_CONSTRAINT: i32 = 4020;
    pub const OPUS_SET_FORCE_CHANNELS: i32 = 4022;
    pub const OPUS_SET_SIGNAL: i32 = 4024;
    pub const OPUS_SET_LSB_DEPTH: i32 = 4036;
    pub const OPUS_SET_FORCE_MODE: i32 = 11002;

    pub const OPUS_AUTO: usize = (-1000isize) as usize;
    pub const OPUS_BANDWIDTH_FULLBAND: usize = 1105;
    pub const OPUS_SIGNAL_MUSIC: usize = 3002;
    pub const MODE_CELT_ONLY: usize = 1002;
    /// Complexity 8 cuts ~35-40% CPU time on the 20ms capture thread vs 10 while keeping fullband CELT quality.
    pub const COMPLEXITY: usize = 8;
    pub const LSB_DEPTH: usize = 24;
}

// ============================================================================
// Structural Hook Resolver (works across Discord.exe Beta & discord_media_core.dll 2.0)
// ============================================================================

macro_rules! aob {
    ($($tok:tt),* $(,)?) => { &[$(aob!(@b $tok)),*] };
    (@b ?) => { None };
    (@b $x:literal) => { Some($x) };
}

const PAT_OPUS_ENCODER_NEW: &[Option<u8>] = aob![
    0x55, 0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53,
    0x48, 0x81, 0xEC, ?, 0x00, 0x00, 0x00,
    0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00, 0x00, 0x00,
    0x48, 0xC7, 0x45, ?, 0xFE, 0xFF, 0xFF, 0xFF,
    0x4D, 0x89, 0xCE, 0x44, 0x89, 0xC7, 0x89, 0xD3, 0x48, 0x89, 0xCE
];

const PAT_BETA_REOPEN_DEV: &[Option<u8>] = aob![
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53,
    0x48, 0x81, 0xEC, 0x28, 0x01, 0x00, 0x00,
    0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00, 0x00, 0x00,
    0x48, 0xC7, 0x85, 0xA0, 0x00, 0x00, 0x00, 0xFE, 0xFF, 0xFF, 0xFF,
    0x4C, 0x89, 0x8D, 0x90, 0x00, 0x00, 0x00,
    0x4C, 0x89, 0x85, 0x88, 0x00, 0x00, 0x00,
    0x88, 0xD3, 0x48, 0x89, 0xCE, 0x48, 0x81, 0xC1, 0xB0, 0x03, 0x00, 0x00
];

#[derive(Clone, Copy, Debug)]
pub struct ResolvedStereo {
    pub opus_encoder_ctl: Option<u32>,
    pub opus_encode_float: Option<u32>,
    pub opus_encoder_create: Option<u32>,
    pub opus_encoder_new: Option<u32>,
    pub conn_set_codecs: Option<u32>,
    pub voice_proc_configure: Option<u32>,
    pub apm_process_capture: Option<u32>,
    pub audio_dev_open: Option<u32>,
    pub audio_dev_reopen: Option<u32>,
    pub tap_producer_push: Option<u32>,
    /// Phoenix 2.0 Self-Mic Test (Loopback) & Voice Messages (Ogg/Opus) stereo hooks
    pub raw_opus_encoder_new: Option<u32>,
    pub raw_opus_encode_float: Option<u32>,
    pub ogg_opus_writer_new: Option<u32>,
    pub create_tap: Option<u32>,
    pub tap_consumer_read: Option<u32>,
    pub mix_into_output: Option<u32>,
    pub mix_mono_const_gain: Option<u32>,
    /// Auto-extracted `AudioDeviceManager` capture format offsets (`0x748/0x74c` Beta, `0x738/0x73c` 2.0)
    pub capture_sr_off: u32,
    pub capture_ch_off: u32,
    /// Auto-extracted `TapProducer.channels` offset (`+0x20` on Phoenix 2.0)
    pub tap_ch_off: u32,
    /// Auto-extracted `TapConsumer.channels` offset (`+0x2c` on Phoenix 2.0)
    pub tap_consumer_ch_off: u32,
    /// Auto-extracted `OggOpusHeaderConfig.channels` offset (`+0x36` on Phoenix 2.0)
    pub ogg_header_ch_off: u32,
}

fn find_first_call_in(pe: &PeView, start_rva: u32, max_scan: usize) -> Option<(u32, u32)> {
    let code = pe.text_slice(start_rva, max_scan)?;
    for i in 0..code.len().saturating_sub(5) {
        if code[i] == 0xE8 {
            let rel = i32::from_le_bytes([code[i + 1], code[i + 2], code[i + 3], code[i + 4]]);
            let call_rva = start_rva + i as u32;
            let dst = call_rva.wrapping_add(5).wrapping_add(rel as u32);
            if pe.is_text_rva(dst) {
                return Some((call_rva, dst));
            }
        }
    }
    None
}

fn walk_back_to_prologue(text: &[u8], hit_off: usize, max_back: usize, prefix: &[u8]) -> Option<usize> {
    let start = hit_off.saturating_sub(max_back);
    let mut i = hit_off;
    while i >= start {
        if i + prefix.len() <= text.len() && &text[i..i + prefix.len()] == prefix {
            return Some(i);
        }
        if i == 0 {
            break;
        }
        i -= 1;
    }
    None
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let nlen = needle.len();
    if nlen == 0 || nlen > hay.len() {
        return None;
    }
    let max_start = hay.len() - nlen;
    if nlen >= 4 {
        let first4 = u32::from_ne_bytes([needle[0], needle[1], needle[2], needle[3]]);
        let mut i = 0usize;
        while i <= max_start {
            let word = u32::from_ne_bytes([hay[i], hay[i + 1], hay[i + 2], hay[i + 3]]);
            if word == first4 && (nlen == 4 || &hay[i + 4..i + nlen] == &needle[4..]) {
                return Some(i);
            }
            i += 1;
        }
        None
    } else if nlen == 3 {
        let (b0, b1, b2) = (needle[0], needle[1], needle[2]);
        let mut i = 0usize;
        while i <= max_start {
            if hay[i] == b0 && hay[i + 1] == b1 && hay[i + 2] == b2 {
                return Some(i);
            }
            i += 1;
        }
        None
    } else {
        hay.windows(nlen).position(|w| w == needle)
    }
}

/// Resolves all 9 stereo hooks and auto-extracts version-specific struct offsets on a `PeView`
/// (`discord_media_core.dll` on Phoenix 2.0, or `Discord.exe` on Legacy Beta).
pub fn resolve_hooks(pe: &PeView) -> ResolvedStereo {
    let text = pe.text;
    let trva = pe.text_rva;

    // 1. OpusEncoder::new
    let opus_new_hits = scan_aob(text, PAT_OPUS_ENCODER_NEW);
    let opus_encoder_new = if opus_new_hits.len() == 1 {
        Some(trva + opus_new_hits[0] as u32)
    } else {
        None
    };

    // 2. opus_encoder_create, raw opus::Encoder::new & 3. opus_encoder_ctl traced structurally from OpusEncoder::new!
    let mut raw_opus_encoder_new = None;
    let mut opus_encoder_create = None;
    let mut opus_encoder_ctl = None;
    if let Some(new_rva) = opus_encoder_new {
        // 1st call in OpusEncoder::new -> opus::Encoder::new -> 1st call = opus_encoder_create (checks 48000 = 0xbb80)
        if let Some((_, wrap_create)) = find_first_call_in(pe, new_rva + 0x20, 0x40) {
            if let Some((_, cand_create)) = find_first_call_in(pe, wrap_create, 0x60) {
                if let Some(cb) = pe.text_slice(cand_create, 0x50) {
                    if find_subslice(cb, &[0x81, 0xF9, 0x80, 0xBB, 0x00, 0x00]).is_some() {
                        raw_opus_encoder_new = Some(wrap_create);
                        opus_encoder_create = Some(cand_create);
                    }
                }
            }
        }
        // `mov r9d, 0xfa00` (64000 bps) -> next call -> wrapper -> 1st call = opus_encoder_ctl
        if let Some(nb) = pe.text_slice(new_rva, 0x140) {
            if let Some(p64k) = find_subslice(nb, &[0x41, 0xB9, 0x00, 0xFA, 0x00, 0x00]) {
                if let Some((_, wrap_ctl)) = find_first_call_in(pe, new_rva + p64k as u32 + 6, 0x20)
                {
                    if let Some((_, cand_ctl)) = find_first_call_in(pe, wrap_ctl, 0x50) {
                        if let Some(cb) = pe.text_slice(cand_ctl, 16) {
                            if cb.starts_with(&[0x89, 0x54, 0x24, 0x10]) {
                                opus_encoder_ctl = Some(cand_ctl);
                            }
                        }
                    }
                }
            }
        }
    }

    // 4. opus_encode_float (lives right before opus_encoder_ctl in libopus; verify +0x60 = 1)
    let mut opus_encode_float = None;
    let enc_prol = &[
        0x48, 0x89, 0x5C, 0x24, 0x08, 0x48, 0x89, 0x6C, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18,
        0x57, 0x48, 0x83, 0xEC, 0x70,
    ];
    let enc_marker = &[0xC7, 0x44, 0x24, 0x60, 0x01, 0x00, 0x00, 0x00];
    if let Some(ctl_rva) = opus_encoder_ctl {
        let ctl_off = (ctl_rva - trva) as usize;
        let lo = ctl_off.saturating_sub(0x400);
        if let Some(rel) = find_subslice(&text[lo..ctl_off], enc_prol) {
            let cand = lo + rel;
            if cand + 0x50 <= text.len() && find_subslice(&text[cand..cand + 0x50], enc_marker).is_some()
            {
                opus_encode_float = Some(trva + cand as u32);
            }
        }
    }
    if opus_encode_float.is_none() {
        let mut off = 0usize;
        let mut hits = Vec::new();
        while off + 0x50 <= text.len() {
            if let Some(rel) = find_subslice(&text[off..], enc_prol) {
                let p = off + rel;
                if p + 0x50 <= text.len() && find_subslice(&text[p..p + 0x50], enc_marker).is_some()
                {
                    hits.push(trva + p as u32);
                }
                off = p + enc_prol.len();
            } else {
                break;
            }
        }
        if hits.len() == 1 {
            opus_encode_float = Some(hits[0]);
        }
    }

    // Fallback for opus_encoder_ctl & opus_encoder_create directly adjacent to opus_encode_float
    // (covers builds like Beta 0.1.0.2208 where OpusEncoder::new's Rust wrapper was inlined differently)
    if let Some(enc_rva) = opus_encode_float {
        let enc_off = (enc_rva - trva) as usize;
        if opus_encoder_ctl.is_none() {
            let hi = (enc_off + 0x200).min(text.len());
            if let Some(rel) = find_subslice(&text[enc_off..hi], &[0x89, 0x54, 0x24, 0x10]) {
                opus_encoder_ctl = Some(trva + (enc_off + rel) as u32);
            }
        }
        if opus_encoder_create.is_none() {
            let lo = enc_off.saturating_sub(0x600);
            if let Some(rel) = find_subslice(&text[lo..enc_off], &[0x81, 0xF9, 0x80, 0xBB, 0x00, 0x00])
            {
                let cmp_off = lo + rel;
                // Walk back <=0x38 bytes to `48 8B C4` or `48 89 5C 24 08` prologue
                let fn_off = walk_back_to_prologue(text, cmp_off, 0x38, &[0x48, 0x8B, 0xC4])
                    .or_else(|| {
                        walk_back_to_prologue(
                            text,
                            cmp_off,
                            0x38,
                            &[0x48, 0x89, 0x5C, 0x24, 0x08],
                        )
                    });
                if let Some(fo) = fn_off {
                    opus_encoder_create = Some(trva + fo as u32);
                }
            }
        }
    }

    // 5. Conn::set_codecs (`[rdx+0x28]`, `[rdx+0x30]`, `lea rcx, [rdx+0x38]`, `shl <reg>, 5`)
    //    Order- and register-independent across Beta 0.1.x, Stable 2.0, and Canary 2.0.101441+.
    let mut conn_hits = Vec::new();
    let mut pos = 0usize;
    while pos + 0x40 <= text.len() {
        if let Some(rel) = find_subslice(&text[pos..], &[0x48, 0x8D, 0x4A, 0x38]) {
            let p = pos + rel;
            let win = &text[p.saturating_sub(24)..p.saturating_add(44).min(text.len())];
            let has_load_28 = win.windows(4).any(|w| {
                (w[0] == 0x48 || w[0] == 0x4C)
                    && w[1] == 0x8B
                    && (w[2] & 0xC7) == 0x42
                    && w[3] == 0x28
            });
            let has_load_30 = has_load_28
                && win.windows(4).any(|w| {
                    (w[0] == 0x48 || w[0] == 0x4C)
                        && w[1] == 0x8B
                        && (w[2] & 0xC7) == 0x42
                        && w[3] == 0x30
                });
            let has_shl5 = has_load_30
                && win.windows(4).any(|w| {
                    (w[0] == 0x48 || w[0] == 0x49)
                        && w[1] == 0xC1
                        && (0xE0..=0xE7).contains(&w[2])
                        && w[3] == 0x05
                });
            if has_shl5 {
                if let Some(fn_off) = walk_back_to_prologue(
                    text,
                    p,
                    0x60,
                    &[
                        0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53,
                        0x48, 0x81, 0xEC,
                    ],
                ) {
                    if let (Some(&b1), Some(&b2)) = (text.get(fn_off + 16), text.get(fn_off + 17)) {
                        if (0x01..=0x04).contains(&b1) && b2 == 0x00 {
                            conn_hits.push(trva + fn_off as u32);
                        }
                    }
                }
            }
            pos = p + 4;
        } else {
            break;
        }
    }
    conn_hits.dedup();
    let conn_set_codecs = if conn_hits.len() == 1 {
        Some(conn_hits[0])
    } else {
        None
    };

    // 6. VoiceProcessingStage::configure (`mov rdx, [rdx+0x630]` + `+0x67b` + `+0x67e`)
    let mut vp_hits = Vec::new();
    pos = 0;
    while pos + 0x70 <= text.len() {
        if let Some(rel) = find_subslice(&text[pos..], &[0x48, 0x8B, 0x92, 0x30, 0x06, 0x00, 0x00])
        {
            let p = pos + rel;
            let win = &text[p..p.saturating_add(0x70).min(text.len())];
            if find_subslice(win, &[0x7B, 0x06, 0x00, 0x00]).is_some()
                && find_subslice(win, &[0x7E, 0x06, 0x00, 0x00]).is_some()
            {
                if let Some(fn_off) = walk_back_to_prologue(text, p, 0x50, &[0x55, 0x41, 0x57]) {
                    vp_hits.push(trva + fn_off as u32);
                }
            }
            pos = p + 7;
        } else {
            break;
        }
    }
    vp_hits.dedup();
    let voice_proc_configure = if vp_hits.len() == 1 {
        Some(vp_hits[0])
    } else {
        None
    };

    // 7. AudioProcessing::process_capture (`mov reg, [rdx+0x488]` + `imul 0x1e0`)
    let mut apm_hits = Vec::new();
    pos = 0;
    while pos + 0x50 <= text.len() {
        if let Some(rel) = find_subslice(&text[pos..], &[0x88, 0x04, 0x00, 0x00]) {
            let p = pos + rel;
            if p >= 3 && text[p - 3] == 0x4C && text[p - 2] == 0x8B {
                let win = &text[p..p.saturating_add(48).min(text.len())];
                if find_subslice(win, &[0xE0, 0x01, 0x00, 0x00]).is_some() {
                    if let Some(fn_off) = walk_back_to_prologue(
                        text,
                        p,
                        0x80,
                        &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53],
                    ) {
                        apm_hits.push(trva + fn_off as u32);
                    }
                }
            }
            pos = p + 4;
        } else {
            break;
        }
    }
    apm_hits.dedup();
    let apm_process_capture = if apm_hits.len() == 1 {
        Some(apm_hits[0])
    } else {
        None
    };

    // 8. AudioDeviceManager::open_device (`movzx eax, dl` + `mov edi, [rcx+rax*scale+sr_off]` + `movzx reg, word [rcx+rax*scale+ch_off]`)
    let mut open_hits: Vec<(u32, u32, u32)> = Vec::new();
    pos = 0;
    while pos + 24 <= text.len() {
        if let Some(rel) = find_subslice(&text[pos..], &[0x0F, 0xB6, 0xC2]) {
            let p = pos + rel;
            let win = &text[p + 3..p.saturating_add(24).min(text.len())];
            // Beta:  `8B BC C1 48 07 00 00 | 0F B7 84 C1 4C 07 00 00`
            // 2.0:   `C1 E0 03 | 8B BC 01 38 07 00 00 | 0F B7 9C 01 3C 07 00 00`
            if let Some(m8b) = find_subslice(win, &[0x8B, 0xBC]) {
                if m8b + 15 <= win.len()
                    && win[m8b + 7] == 0x0F
                    && win[m8b + 8] == 0xB7
                    && win[m8b + 10] == win[m8b + 2]
                {
                    let sr_off = u32::from_le_bytes([
                        win[m8b + 3],
                        win[m8b + 4],
                        win[m8b + 5],
                        win[m8b + 6],
                    ]);
                    let ch_off = u32::from_le_bytes([
                        win[m8b + 11],
                        win[m8b + 12],
                        win[m8b + 13],
                        win[m8b + 14],
                    ]);
                    if (0x500..=0x1400).contains(&sr_off) && ch_off == sr_off + 4 {
                        let fn_rva = pe
                            .enclosing_function(trva + p as u32)
                            .map(|(fb, _)| fb)
                            .or_else(|| {
                                walk_back_to_prologue(
                                    text,
                                    p,
                                    0x60,
                                    &[0x55, 0x41, 0x57, 0x41, 0x56],
                                )
                                .map(|fo| trva + fo as u32)
                            });
                        if let Some(rva) = fn_rva {
                            open_hits.push((rva, sr_off, ch_off));
                        }
                    }
                }
            }
            pos = p + 3;
        } else {
            break;
        }
    }
    open_hits.dedup_by_key(|x| x.0);
    let (audio_dev_open, capture_sr_off, capture_ch_off) = if open_hits.len() == 1 {
        (Some(open_hits[0].0), open_hits[0].1, open_hits[0].2)
    } else {
        (None, 0x748, 0x74c)
    };

    // 9. AudioDeviceManager::reopen_device:
    //    - Beta: standalone AOB
    //    - Phoenix 2.0: caller of `open_device` (`0xc66c60`) with `cmp qword [rcx+0x648], -1`
    let mut audio_dev_reopen = {
        let h = scan_aob(text, PAT_BETA_REOPEN_DEV);
        if h.len() == 1 {
            Some(trva + h[0] as u32)
        } else {
            None
        }
    };
    if audio_dev_reopen.is_none() {
        if let Some(open_rva) = audio_dev_open {
            // Look for callers of `open_device` within `[open_rva - 0x40000 .. open_rva]`
            let open_off = (open_rva - trva) as usize;
            let lo = open_off.saturating_sub(0x40000);
            let mut cands = Vec::new();
            for i in lo..open_off.saturating_sub(5) {
                if text[i] == 0xE8 {
                    let rel = i32::from_le_bytes([text[i + 1], text[i + 2], text[i + 3], text[i + 4]]);
                    let dst = (trva + i as u32).wrapping_add(5).wrapping_add(rel as u32);
                    if dst == open_rva {
                        let caller_rva = pe
                            .enclosing_function(trva + i as u32)
                            .map(|(fb, _)| fb)
                            .or_else(|| {
                                walk_back_to_prologue(
                                    text,
                                    i,
                                    0x800,
                                    &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53],
                                )
                                .map(|fo| trva + fo as u32)
                            });
                        if let Some(fn_rva) = caller_rva {
                            // Verify `mov ebx, edx; mov rsi, rcx; cmp qword [rcx+off], -1` (`89 D3 48 89 CE 48 83 B9`) in prologue
                            if let Some(hdr) = pe.text_slice(fn_rva, 0x50) {
                                if find_subslice(hdr, &[0x89, 0xD3, 0x48, 0x89, 0xCE, 0x48, 0x83, 0xB9]).is_some() {
                                    cands.push(fn_rva);
                                }
                            }
                        }
                    }
                }
            }
            cands.dedup();
            if cands.len() == 1 {
                audio_dev_reopen = Some(cands[0]);
            }
        }
    }

    // 10. audio_pipeline::tap::TapProducer::push (Phoenix 2.0 Stable / PTB / Canary)
    //     Uniquely identified by its 100ns timestamp overflow guard constant `0x013a92a305532618`
    //     preceded by `movzx eax, word ptr [rdi + ch_off]; test ax, ax` (`0f b7 47 <off> 66 85 c0`).
    let mut tap_hits: Vec<(u32, u32)> = Vec::new();
    let tap_magic = &[0x18, 0x26, 0x53, 0x05, 0xA3, 0x92, 0x3A, 0x01];
    let mut tpos = 0usize;
    while tpos + tap_magic.len() <= text.len() {
        if let Some(rel) = find_subslice(&text[tpos..], tap_magic) {
            let p = tpos + rel;
            let lo = p.saturating_sub(0x70);
            let win = &text[lo..p];
            if let Some(ch_pos) = win.windows(7).position(|w| {
                w[0] == 0x0F
                    && w[1] == 0xB7
                    && (w[2] & 0xF8) == 0x40
                    && (0x10..=0x40).contains(&w[3])
                    && w[4] == 0x66
                    && w[5] == 0x85
                    && w[6] == 0xC0
            }) {
                let ch_off = win[ch_pos + 3] as u32;
                if let Some(fn_off) = walk_back_to_prologue(
                    text,
                    p,
                    0x220,
                    &[
                        0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53,
                    ],
                ) {
                    tap_hits.push((trva + fn_off as u32, ch_off));
                }
            }
            tpos = p + tap_magic.len();
        } else {
            break;
        }
    }
    tap_hits.dedup_by_key(|x| x.0);
    let (tap_producer_push, tap_ch_off) = if tap_hits.len() == 1 {
        (Some(tap_hits[0].0), tap_hits[0].1)
    } else {
        (None, 0x20)
    };

    // 11. opus::Encoder::encode_float (unique caller of `opus_encode_float` on Phoenix 2.0)
    let mut raw_opus_encode_float = None;
    if let Some(ef_rva) = opus_encode_float {
        let mut ef_callers = Vec::new();
        for i in 0..text.len().saturating_sub(5) {
            if text[i] == 0xE8 {
                let rel = i32::from_le_bytes([text[i + 1], text[i + 2], text[i + 3], text[i + 4]]);
                let dst = (trva + i as u32).wrapping_add(5).wrapping_add(rel as u32);
                if dst == ef_rva {
                    if let Some((fb, _)) = pe.enclosing_function(trva + i as u32) {
                        ef_callers.push(fb);
                    }
                }
            }
        }
        ef_callers.sort_unstable();
        ef_callers.dedup();
        if ef_callers.len() == 1 {
            raw_opus_encode_float = Some(ef_callers[0]);
        }
    }

    // 12. OggOpusWriter::new (writes immediate `"OpusHead"` + version=1 + `[rdi+ch_off]`)
    let mut ogg_hits: Vec<(u32, u32)> = Vec::new();
    let opus_head_imm = b"OpusHead";
    let mut opos = 0usize;
    while opos + 0x70 <= text.len() {
        if let Some(rel) = find_subslice(&text[opos..], opus_head_imm) {
            let p = opos + rel;
            let win = &text[p + 8..(p + 0x78).min(text.len())];
            // Version byte store `mov byte [rax+rsi+8], 1` (`C6 44 30 08 01`) followed by `movzx ebx, byte [rdi+ch_off]` (`0F B6 5F <off>`)
            if let Some(vpos) = find_subslice(win, &[0xC6, 0x44, 0x30, 0x08, 0x01]) {
                let tail = &win[vpos + 5..(vpos + 0x28).min(win.len())];
                if let Some(cpos) = tail
                    .windows(4)
                    .position(|w| w[0] == 0x0F && w[1] == 0xB6 && (w[2] & 0xC7) == 0x47 && (0x20..=0x60).contains(&w[3]))
                {
                    let ch_off = tail[cpos + 3] as u32;
                    if let Some((fb, _)) = pe.enclosing_function(trva + p as u32) {
                        ogg_hits.push((fb, ch_off));
                    }
                }
            }
            opos = p + opus_head_imm.len();
        } else {
            break;
        }
    }
    ogg_hits.dedup_by_key(|x| x.0);
    let (ogg_opus_writer_new, ogg_header_ch_off) = if ogg_hits.len() == 1 {
        (Some(ogg_hits[0].0), ogg_hits[0].1)
    } else {
        (None, 0x36)
    };

    // 13. create_tap (`ch * ms * 48`: `48 C1 E1 04 48 8D 14 49` near `41 83 F9 0B`)
    let mut ctap_hits = Vec::new();
    let mut cpos = 0usize;
    while cpos + 8 <= text.len() {
        if let Some(rel) = find_subslice(&text[cpos..], &[0x48, 0xC1, 0xE1, 0x04, 0x48, 0x8D, 0x14, 0x49]) {
            let p = cpos + rel;
            let lo = p.saturating_sub(0x30);
            if find_subslice(&text[lo..p], &[0x41, 0x83, 0xF9, 0x0B]).is_some() {
                if let Some((fb, _)) = pe.enclosing_function(trva + p as u32) {
                    ctap_hits.push(fb);
                }
            }
            cpos = p + 8;
        } else {
            break;
        }
    }
    ctap_hits.sort_unstable();
    ctap_hits.dedup();
    let create_tap = if ctap_hits.len() == 1 { Some(ctap_hits[0]) } else { None };

    // 14-16. Self-Mic Test Loopback: `mix_into_output`, `TapConsumer::read`, `mix_mono_to_stereo_const_gain`
    //        Anchored on the unique `mov qword [rsp+0x28], 1` (`src_ch = 1`) right after the f32::NAN (`7FC00000`) loopback guard.
    let mut mix_into_output = None;
    let mut tap_consumer_read = None;
    let mut tap_consumer_ch_off = 0x2cu32;
    let mut mix_mono_const_gain = None;
    let mut lb_sites: Vec<(usize, u32)> = Vec::new();
    let mut mpos = 0usize;
    while mpos + 32 <= text.len() {
        if let Some(rel) = find_subslice(&text[mpos..], &[0x48, 0xC7, 0x44, 0x24, 0x28, 0x01, 0x00, 0x00, 0x00]) {
            let p = mpos + rel;
            let lo = p.saturating_sub(0x90);
            if find_subslice(&text[lo..p], &[0x00, 0x00, 0xC0, 0x7F]).is_some() {
                if let Some((_, dst)) = find_first_call_in(pe, trva + p as u32 + 9, 28) {
                    lb_sites.push((p, dst));
                }
            }
            mpos = p + 9;
        } else {
            break;
        }
    }
    if lb_sites.len() == 1 {
        let (lb_p, mix_dst) = lb_sites[0];
        mix_into_output = Some(mix_dst);

        // `TapConsumer::read`: `call dst; nop; test al, al` within `-0x140..-0x40` before the NaN guard
        let scan_lo = lb_p.saturating_sub(0x140);
        let scan_hi = lb_p.saturating_sub(0x40);
        for k in scan_lo..scan_hi {
            if k + 8 <= text.len()
                && text[k] == 0xE8
                && text[k + 5] == 0x90
                && text[k + 6] == 0x84
                && text[k + 7] == 0xC0
            {
                let rel = i32::from_le_bytes([text[k + 1], text[k + 2], text[k + 3], text[k + 4]]);
                let dst = (trva + k as u32).wrapping_add(5).wrapping_add(rel as u32);
                if let Some(body) = pe.text_slice(dst, 0x140) {
                    if let Some(ch_i) = body.windows(4).position(|w| {
                        w[0] == 0x0F && w[1] == 0xB7 && (w[2] & 0xF8) == 0x48 && (0x18..=0x48).contains(&w[3])
                    }) {
                        tap_consumer_read = Some(dst);
                        tap_consumer_ch_off = body[ch_i + 3] as u32;
                        break;
                    }
                }
            }
        }

        // `mix_mono_to_stereo_const_gain`: follow `jnp <steady_target>` (`0F 8B <rel32>`) within `-0xC0..-0x40`
        let jnp_lo = lb_p.saturating_sub(0xC0);
        for k in jnp_lo..scan_hi {
            if k + 6 <= text.len() && text[k] == 0x0F && text[k + 1] == 0x8B {
                let rel = i32::from_le_bytes([text[k + 2], text[k + 3], text[k + 4], text[k + 5]]);
                let tgt = (trva + k as u32).wrapping_add(6).wrapping_add(rel as u32);
                if let Some((_, mc_dst)) = find_first_call_in(pe, tgt, 0x50) {
                    mix_mono_const_gain = Some(mc_dst);
                }
                break;
            }
        }
    }

    ResolvedStereo {
        opus_encoder_ctl,
        opus_encode_float,
        opus_encoder_create,
        opus_encoder_new,
        conn_set_codecs,
        voice_proc_configure,
        apm_process_capture,
        audio_dev_open,
        audio_dev_reopen,
        tap_producer_push,
        raw_opus_encoder_new,
        raw_opus_encode_float,
        ogg_opus_writer_new,
        create_tap,
        tap_consumer_read,
        mix_into_output,
        mix_mono_const_gain,
        capture_sr_off,
        capture_ch_off,
        tap_ch_off,
        tap_consumer_ch_off,
        ogg_header_ch_off,
    }
}

static HOOKS_TOTAL_COUNT: AtomicU32 = AtomicU32::new(17);

// ============================================================================
// Runtime Hook State & Live Lock-Free Telemetry
// ============================================================================

static ORIG_OPUS_ENCODER_CTL: AtomicUsize = AtomicUsize::new(0);
static ORIG_OPUS_ENCODE_FLOAT: AtomicUsize = AtomicUsize::new(0);
static ORIG_OPUS_ENCODER_CREATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_OPUS_ENCODER_NEW: AtomicUsize = AtomicUsize::new(0);
static ORIG_CONN_SET_CODECS: AtomicUsize = AtomicUsize::new(0);
static ORIG_VOICE_PROC_CONFIGURE: AtomicUsize = AtomicUsize::new(0);
static ORIG_APM_PROCESS_CAPTURE: AtomicUsize = AtomicUsize::new(0);
static ORIG_AUDIO_DEV_OPEN: AtomicUsize = AtomicUsize::new(0);
static ORIG_AUDIO_DEV_REOPEN: AtomicUsize = AtomicUsize::new(0);
static ORIG_TAP_PRODUCER_PUSH: AtomicUsize = AtomicUsize::new(0);
static ORIG_RAW_OPUS_ENCODER_NEW: AtomicUsize = AtomicUsize::new(0);
static ORIG_RAW_OPUS_ENCODE_FLOAT: AtomicUsize = AtomicUsize::new(0);
static ORIG_OGG_OPUS_WRITER_NEW: AtomicUsize = AtomicUsize::new(0);
static ORIG_CREATE_TAP: AtomicUsize = AtomicUsize::new(0);
static ORIG_TAP_CONSUMER_READ: AtomicUsize = AtomicUsize::new(0);
static ORIG_MIX_INTO_OUTPUT: AtomicUsize = AtomicUsize::new(0);
static ORIG_MIX_MONO_CONST_GAIN: AtomicUsize = AtomicUsize::new(0);
static TAP_CH_OFF: AtomicU32 = AtomicU32::new(0x20);
static TAP_CONSUMER_CH_OFF: AtomicU32 = AtomicU32::new(0x2c);
static OGG_HEADER_CH_OFF: AtomicU32 = AtomicU32::new(0x36);
static TAP_DOWNMIX_COUNT: AtomicU64 = AtomicU64::new(0);
static STEREO_MIC_TEST_FRAMES: AtomicU64 = AtomicU64::new(0);
static STEREO_VOICEMSG_FRAMES: AtomicU64 = AtomicU64::new(0);
static PENDING_FORCED_MIC_ENCODER: AtomicU32 = AtomicU32::new(0);
static DSP_STATE: OnceLock<Mutex<DspState>> = OnceLock::new();
static LAST_GATE_CLOSED: AtomicBool = AtomicBool::new(false);

const MAX_VOICEMSG_ENCODERS: usize = 32;
static VOICEMSG_ENCODERS: [AtomicUsize; MAX_VOICEMSG_ENCODERS] =
    [const { AtomicUsize::new(0) }; MAX_VOICEMSG_ENCODERS];
static VOICEMSG_ENCODER_NEXT: AtomicUsize = AtomicUsize::new(0);
static ZERO_STEREO_1920: [f32; 1920] = [0.0f32; 1920];

fn track_voicemsg_encoder(st: *mut c_void) {
    let addr = st as usize;
    if addr == 0 {
        return;
    }
    for slot in &VOICEMSG_ENCODERS {
        if slot.load(Ordering::Relaxed) == addr {
            return;
        }
    }
    let idx = VOICEMSG_ENCODER_NEXT.fetch_add(1, Ordering::Relaxed) % MAX_VOICEMSG_ENCODERS;
    VOICEMSG_ENCODERS[idx].store(addr, Ordering::Release);
}

fn is_voicemsg_encoder(st: *mut c_void) -> bool {
    let addr = st as usize;
    if addr == 0 {
        return false;
    }
    VOICEMSG_ENCODERS
        .iter()
        .any(|slot| slot.load(Ordering::Acquire) == addr)
}

#[derive(Clone, Copy)]
struct HotStereoCfg {
    enabled: bool,
    cbr: bool,
    celt: bool,
    music: bool,
    fullband: bool,
    disable_dtx: bool,
    apm_guard: bool,
    mic_test_stereo: bool,
    voice_msg_stereo: bool,
    voice_msg_bitrate_kbps: u32,
    /// `0` = Auto (follow Discord voice channel bitrate slider), or `64..=510`.
    bitrate_kbps: u32,
}

impl HotStereoCfg {
    fn pack(cfg: &LeetcordConfig) -> u64 {
        let mut b = 0u64;
        if cfg.stereo_enabled { b |= 1 << 0; }
        if cfg.stereo_cbr { b |= 1 << 1; }
        if cfg.stereo_celt { b |= 1 << 2; }
        if cfg.stereo_music { b |= 1 << 3; }
        if cfg.stereo_fullband { b |= 1 << 4; }
        if cfg.stereo_disable_dtx { b |= 1 << 5; }
        if cfg.stereo_apm_guard { b |= 1 << 6; }
        if cfg.stereo_mic_test { b |= 1 << 7; }
        if cfg.stereo_voice_messages { b |= 1 << 8; }
        let vm_kbps = cfg.stereo_voice_message_bitrate_kbps.clamp(64, 510) as u64;
        b |= (vm_kbps & 0x3FF) << 16;
        let mic_kbps = if cfg.stereo_bitrate_kbps == 0 {
            0u64
        } else {
            cfg.stereo_bitrate_kbps.clamp(64, 510) as u64
        };
        b |= (mic_kbps & 0x3FF) << 26;
        b
    }

    #[inline]
    fn load() -> Self {
        let b = HOT_STEREO_CFG.load(Ordering::Relaxed);
        let locked = crate::is_critical_update_locked();
        let raw_vm_kbps = ((b >> 16) & 0x3FF) as u32;
        let raw_mic_kbps = ((b >> 26) & 0x3FF) as u32;
        Self {
            enabled: ((b & (1 << 0)) != 0) && !locked,
            cbr: (b & (1 << 1)) != 0,
            celt: (b & (1 << 2)) != 0,
            music: (b & (1 << 3)) != 0,
            fullband: (b & (1 << 4)) != 0,
            disable_dtx: (b & (1 << 5)) != 0,
            apm_guard: (b & (1 << 6)) != 0,
            mic_test_stereo: ((b & (1 << 7)) != 0) && !locked,
            voice_msg_stereo: ((b & (1 << 8)) != 0) && !locked,
            voice_msg_bitrate_kbps: if raw_vm_kbps >= 64 { raw_vm_kbps } else { 128 },
            bitrate_kbps: if raw_mic_kbps == 0 {
                0
            } else {
                raw_mic_kbps.clamp(64, 510)
            },
        }
    }

    #[inline]
    fn want_stereo_capture(self) -> bool {
        self.enabled || self.mic_test_stereo || self.voice_msg_stereo
    }

    #[inline]
    fn voice_msg_bitrate_bps(self) -> usize {
        (self.voice_msg_bitrate_kbps.clamp(64, 510) as usize) * 1000
    }

    #[inline]
    fn effective_mic_bitrate_bps(self) -> usize {
        if !self.enabled || self.bitrate_kbps == 0 {
            LAST_DISCORD_BITRATE_BPS
                .load(Ordering::Acquire)
                .clamp(6_000, 512_000)
        } else {
            (self.bitrate_kbps.clamp(64, 510) as usize) * 1000
        }
    }
}

static HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static LEGACY_CONFLICT: AtomicBool = AtomicBool::new(false);
static WAITING_MEDIA: AtomicBool = AtomicBool::new(false);
static CAPTURE_SR_OFF: AtomicU32 = AtomicU32::new(0x748);
static CAPTURE_CH_OFF: AtomicU32 = AtomicU32::new(0x74c);

static CONFIG_GEN: AtomicU64 = AtomicU64::new(1);
static LAST_APPLIED_GEN: AtomicU64 = AtomicU64::new(0);
static HOT_STEREO_CFG: AtomicU64 = AtomicU64::new(0x7F | (128u64 << 16) | (320u64 << 26));
static LAST_DISCORD_BITRATE_BPS: AtomicUsize = AtomicUsize::new(64_000);
static LOGGED_FIRST_FRAME_ENC: AtomicUsize = AtomicUsize::new(0);
static ENCODE_ERR_LOGGED: AtomicU32 = AtomicU32::new(0);

struct TlsStereoScratch {
    lb_ready: bool,
    lb_src: usize,
    lb_len: usize,
    lb_buf: [f32; 1920],
    lb_dsp_out: [f32; 1920],
    lb_dsp: DspState,
    lb_last_gain: f32,
    vm_ready: bool,
    vm_buf: [f32; 1920],
    vm_dsp_out: [f32; 1920],
    vm_dsp: DspState,
    vm_last_gain: f32,
}

impl TlsStereoScratch {
    fn new() -> Self {
        Self {
            lb_ready: false,
            lb_src: 0,
            lb_len: 0,
            lb_buf: [0.0f32; 1920],
            lb_dsp_out: [0.0f32; 1920],
            lb_dsp: DspState::new(),
            lb_last_gain: 1.0,
            vm_ready: false,
            vm_buf: [0.0f32; 1920],
            vm_dsp_out: [0.0f32; 1920],
            vm_dsp: DspState::new(),
            vm_last_gain: 1.0,
        }
    }
}

thread_local! {
    /// True while inside `OpusEncoder::new` invoked natively with `stereo_enum == 1`
    /// (Go Live / Soundshare stereo audio stream, distinct from voice mic!).
    static IN_NATIVE_STEREO_ENCODER_NEW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// True while inside `OpusEncoder::new` (voice call / Go Live), distinguishing it from `VoiceRecorder::start`.
    static IN_VOICE_OPUS_ENCODER_NEW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// True while inside `opus::Encoder::new` creating a stereo Voice Message encoder.
    static IN_VOICEMSG_ENCODER_NEW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Per-thread scratch & isolated DSP state for Self-Mic Test loopback and Voice Messages.
    static TLS_STEREO_SCRATCH: std::cell::RefCell<TlsStereoScratch> =
        std::cell::RefCell::new(TlsStereoScratch::new());
}
static GAIN_MULT_BITS: AtomicU32 = AtomicU32::new(0x3F80_0000); // 1.0f32
static LAST_APPLIED_GAIN_BITS: AtomicU32 = AtomicU32::new(0x3F80_0000);

static LAST_ENCODE_TICK: AtomicU64 = AtomicU64::new(0);
static LAST_CLIP_TICK: AtomicU64 = AtomicU64::new(0);
static LAST_CAPTURE_CH: AtomicU32 = AtomicU32::new(0);
static LAST_FRAME_BYTES: AtomicU32 = AtomicU32::new(0);
static LAST_TRUE_STEREO: AtomicBool = AtomicBool::new(true);
static APM_RESTORED_COUNT: AtomicU64 = AtomicU64::new(0);

const MAX_TRACKED_ENCODERS: usize = 64;
static STEREO_ENCODERS: [AtomicUsize; MAX_TRACKED_ENCODERS] =
    [const { AtomicUsize::new(0) }; MAX_TRACKED_ENCODERS];
static STEREO_ENCODER_NEXT: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug)]
pub struct StereoSnapshot {
    pub hooks_active: u32,
    pub hooks_total: u32,
    pub legacy_conflict: bool,
    pub waiting_media: bool,
    pub in_call: bool,
    pub clipping: bool,
    pub true_stereo: bool,
    pub capture_ch: u32,
    pub frame_bytes: u32,
    pub apm_restored: u64,
    pub gate_closed: bool,
    pub tap_downmixed: u64,
    pub stereo_mic_test_frames: u64,
    pub stereo_voicemsg_frames: u64,
    pub discord_bitrate_kbps: u32,
}

pub fn status_snapshot() -> StereoSnapshot {
    let now = unsafe { GetTickCount64() };
    let last = LAST_ENCODE_TICK.load(Ordering::Acquire);
    let last_clip = LAST_CLIP_TICK.load(Ordering::Acquire);
    let in_call = last != 0 && now.saturating_sub(last) < 1500;
    let clipping = in_call && last_clip != 0 && now.saturating_sub(last_clip) < 400;
    StereoSnapshot {
        hooks_active: HOOKS_ACTIVE.load(Ordering::Relaxed),
        hooks_total: HOOKS_TOTAL_COUNT.load(Ordering::Relaxed),
        legacy_conflict: LEGACY_CONFLICT.load(Ordering::Relaxed),
        waiting_media: WAITING_MEDIA.load(Ordering::Relaxed),
        in_call,
        clipping,
        true_stereo: LAST_TRUE_STEREO.load(Ordering::Relaxed),
        capture_ch: LAST_CAPTURE_CH.load(Ordering::Relaxed),
        frame_bytes: LAST_FRAME_BYTES.load(Ordering::Relaxed),
        apm_restored: APM_RESTORED_COUNT.load(Ordering::Relaxed),
        gate_closed: in_call && LAST_GATE_CLOSED.load(Ordering::Relaxed),
        tap_downmixed: TAP_DOWNMIX_COUNT.load(Ordering::Relaxed),
        stereo_mic_test_frames: STEREO_MIC_TEST_FRAMES.load(Ordering::Relaxed),
        stereo_voicemsg_frames: STEREO_VOICEMSG_FRAMES.load(Ordering::Relaxed),
        discord_bitrate_kbps: (LAST_DISCORD_BITRATE_BPS.load(Ordering::Relaxed) / 1000) as u32,
    }
}

#[inline]
fn db_to_linear(db: i16) -> f32 {
    if db == 0 {
        1.0
    } else {
        10.0f32.powf((db as f32) / 20.0)
    }
}

#[inline]
fn stereo_metrics(interleaved: &[f32]) -> (f32, f32, f32) {
    let mut peak_l = 0.0f32;
    let mut peak_r = 0.0f32;
    let mut peak_diff = 0.0f32;
    for chunk in interleaved.chunks_exact(2) {
        let l = chunk[0];
        let r = chunk[1];
        let al = l.abs();
        let ar = r.abs();
        let d = (l - r).abs();
        if al > peak_l {
            peak_l = al;
        }
        if ar > peak_r {
            peak_r = ar;
        }
        if d > peak_diff {
            peak_diff = d;
        }
    }
    (peak_l, peak_r, peak_diff)
}

fn track_stereo_encoder(st: *mut c_void) {
    let addr = st as usize;
    if addr == 0 {
        return;
    }
    for slot in &STEREO_ENCODERS {
        if slot.load(Ordering::Relaxed) == addr {
            return;
        }
    }
    let idx = STEREO_ENCODER_NEXT.fetch_add(1, Ordering::Relaxed) % MAX_TRACKED_ENCODERS;
    STEREO_ENCODERS[idx].store(addr, Ordering::Release);
}

fn is_tracked_stereo_encoder(st: *mut c_void) -> bool {
    let addr = st as usize;
    if addr == 0 {
        return false;
    }
    STEREO_ENCODERS
        .iter()
        .any(|slot| slot.load(Ordering::Acquire) == addr)
}

/// Called whenever the user edits Stereo settings in the Plugin Hub UI.
pub fn notify_config_changed(cfg: &LeetcordConfig) {
    HOT_STEREO_CFG.store(HotStereoCfg::pack(cfg), Ordering::Release);
    HotDspConfig::store_from(cfg);
    GAIN_MULT_BITS.store(db_to_linear(cfg.stereo_gain_db).to_bits(), Ordering::Release);
    CONFIG_GEN.fetch_add(1, Ordering::Release);
    let br_str = if cfg.stereo_bitrate_kbps == 0 {
        format!(
            "auto({}k)",
            LAST_DISCORD_BITRATE_BPS.load(Ordering::Relaxed) / 1000
        )
    } else {
        format!("{}k", cfg.stereo_bitrate_kbps)
    };
    crate::log_line(&format!(
        "[stereo] config updated: enabled={} bitrate={br_str} cbr={} gain={:+}dB w={}% bal={} haas={}ms eq={}/{}/{} gate={}dB hpf={} comp={} hard={}",
        cfg.stereo_enabled,
        cfg.stereo_cbr,
        cfg.stereo_gain_db,
        cfg.stereo_width,
        cfg.stereo_balance,
        cfg.stereo_haas_ms,
        cfg.stereo_eq_bass_db,
        cfg.stereo_eq_mid_db,
        cfg.stereo_eq_treble_db,
        cfg.stereo_gate_db,
        cfg.stereo_hpf,
        cfg.stereo_compressor,
        cfg.stereo_hard_clip,
    ));
}

pub fn trigger_live_reapply() {
    CONFIG_GEN.fetch_add(1, Ordering::Release);
}

// ============================================================================
// Function Types & Shared Opus CTL Applier
// ============================================================================

type FnConnSetCodecs =
    unsafe extern "C" fn(conn: *mut u8, selection: *mut u8, a3: usize, a4: usize, a5: u32);
type FnOpusEncoderNew =
    unsafe extern "C" fn(out: *mut u8, pt: u8, stereo_enum: u8, cfg: *const u8) -> *mut u8;
type FnOpusEncoderCreate =
    unsafe extern "C" fn(fs: i32, channels: i32, application: i32, error: *mut i32) -> *mut c_void;
type FnOpusEncoderCtl =
    unsafe extern "C" fn(st: *mut c_void, request: i32, arg1: usize, arg2: usize) -> i32;
type FnOpusEncodeFloat = unsafe extern "C" fn(
    st: *mut c_void,
    pcm: *const f32,
    frame_size: i32,
    data: *mut u8,
    max_data_bytes: i32,
) -> i32;
type FnVoiceProcConfigure = unsafe extern "C" fn(
    out: *mut u8,
    stage: *mut u8,
    capture_channels: usize,
    sample_rate_enum: u8,
) -> *mut u8;
type FnApmProcessCapture = unsafe extern "C" fn(
    out: *mut u8,
    apm: *mut u8,
    samples_ptr: *mut f32,
    samples_len: usize,
    meta: *const u8,
) -> *mut u8;
type FnAudioDevOpen = unsafe extern "C" fn(this: *mut u8, dir: u8);
type FnAudioDevReopen =
    unsafe extern "C" fn(this: *mut u8, dir: u8, a3: usize, a4: usize);
type FnTapProducerPush =
    unsafe extern "C" fn(tap: *mut u8, samples: *const f32, samples_len: usize, ts: u64);
type FnRawOpusEncoderNew =
    unsafe extern "C" fn(out: *mut u8, sr_enum: u8, ch_enum: u8, app_enum: u8) -> *mut u8;
type FnRawOpusEncodeFloat = unsafe extern "C" fn(
    out: *mut u8,
    enc: *mut u8,
    pcm_ptr: *const f32,
    pcm_len: usize,
    out_buf: *mut u8,
    out_cap: usize,
) -> *mut u8;
type FnOggOpusWriterNew =
    unsafe extern "C" fn(out: *mut u8, writer: *mut u8, serial: u32, header_cfg: *mut u8) -> *mut u8;
type FnCreateTap =
    unsafe extern "C" fn(out: *mut u8, point: u8, channels: u16, buffer_ms: u32) -> *mut u8;
type FnTapConsumerRead =
    unsafe extern "C" fn(consumer: *mut u8, dst: *mut f32, len: usize) -> bool;
type FnMixIntoOutput = unsafe extern "C" fn(
    mode: u8,
    out_buf: *mut f32,
    out_len: usize,
    src_buf: *const f32,
    src_len: usize,
    src_ch: usize,
    out_ch: usize,
    prev_gain: f32,
    target_gain: f32,
);
type FnMixMonoConstGain = unsafe extern "C" fn(
    mode: u8,
    out_buf: *mut f32,
    out_len: usize,
    src_buf: *const f32,
    src_len: usize,
    gain_pair: u64,
);

unsafe fn apply_opus_ctls(ctl: FnOpusEncoderCtl, st: *mut c_void, cfg: &HotStereoCfg) -> String {
    let force_ch = if cfg.enabled { 2 } else { opus::OPUS_AUTO };
    let r_ch = ctl(st, opus::OPUS_SET_FORCE_CHANNELS, force_ch, 0);

    let br = cfg.effective_mic_bitrate_bps();
    let r_br = ctl(st, opus::OPUS_SET_BITRATE, br, 0);

    let vbr = if cfg.enabled && cfg.cbr { 0 } else { 1 };
    let r_vbr = ctl(st, opus::OPUS_SET_VBR, vbr, 0);
    // In VBR mode, enforce Constrained VBR (CVBR) to prevent wild bitrate drops and jitter buffer spikes.
    let cvbr = if vbr == 1 { 1 } else { 0 };
    let r_cvbr = ctl(st, opus::OPUS_SET_VBR_CONSTRAINT, cvbr, 0);

    let mode = if cfg.enabled && cfg.celt {
        opus::MODE_CELT_ONLY
    } else {
        opus::OPUS_AUTO
    };
    let r_mode = ctl(st, opus::OPUS_SET_FORCE_MODE, mode, 0);

    let sig = if cfg.enabled && cfg.music {
        opus::OPUS_SIGNAL_MUSIC
    } else {
        opus::OPUS_AUTO
    };
    let r_sig = ctl(st, opus::OPUS_SET_SIGNAL, sig, 0);

    let bw = if cfg.enabled && cfg.fullband {
        opus::OPUS_BANDWIDTH_FULLBAND
    } else {
        opus::OPUS_AUTO
    };
    let r_bw1 = ctl(st, opus::OPUS_SET_MAX_BANDWIDTH, bw, 0);
    let r_bw2 = ctl(st, opus::OPUS_SET_BANDWIDTH, bw, 0);

    let dtx = if cfg.enabled && cfg.disable_dtx { 0 } else { 1 };
    let r_dtx = ctl(st, opus::OPUS_SET_DTX, dtx, 0);

    let r_comp = ctl(st, opus::OPUS_SET_COMPLEXITY, opus::COMPLEXITY, 0);
    let r_lsb = ctl(st, opus::OPUS_SET_LSB_DEPTH, opus::LSB_DEPTH, 0);

    let fec = if cfg.enabled && cfg.celt { 0 } else { 1 };
    let r_fec = ctl(st, opus::OPUS_SET_INBAND_FEC, fec, 0);

    format!(
        "ch={}({r_ch}) br={br}{}({r_br}) cbr={}({r_vbr}) cvbr={cvbr}({r_cvbr}) celt={}({r_mode}) music={}({r_sig}) fb={}({r_bw1},{r_bw2}) dtx={dtx}({r_dtx}) fec={fec}({r_fec}) c={}({r_comp}) lsb={}({r_lsb})",
        if cfg.enabled { "2" } else { "auto" },
        if cfg.enabled && cfg.bitrate_kbps == 0 { "[auto]" } else { "" },
        if vbr == 0 { 1 } else { 0 },
        if mode == opus::MODE_CELT_ONLY { 1 } else { 0 },
        if sig == opus::OPUS_SIGNAL_MUSIC { 1 } else { 0 },
        if bw == opus::OPUS_BANDWIDTH_FULLBAND { 1 } else { 0 },
        opus::COMPLEXITY,
        opus::LSB_DEPTH,
    )
}

// ============================================================================
// Detours
// ============================================================================

unsafe extern "C" fn detour_conn_set_codecs(
    conn: *mut u8,
    selection: *mut u8,
    a3: usize,
    a4: usize,
    a5: u32,
) {
    let hot = HotStereoCfg::load();
    if hot.enabled && !selection.is_null() {
        let stereo_ptr = selection.add(0x58);
        let prev = *stereo_ptr;
        if prev != 1 {
            *stereo_ptr = 1;
            PENDING_FORCED_MIC_ENCODER.store(1, Ordering::Release);
            crate::log_line(&format!(
                "[stereo] Conn::set_codecs: forced stereo_send {prev} -> 1"
            ));
        }
    }
    let orig: FnConnSetCodecs =
        std::mem::transmute(ORIG_CONN_SET_CODECS.load(Ordering::Acquire));
    orig(conn, selection, a3, a4, a5);
}

unsafe extern "C" fn detour_opus_encoder_new(
    out: *mut u8,
    pt: u8,
    stereo_enum: u8,
    cfg_ptr: *const u8,
) -> *mut u8 {
    let hot = HotStereoCfg::load();
    let consumed_forced_mic = PENDING_FORCED_MIC_ENCODER
        .compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok();
    let native_stereo = stereo_enum == 1 && !consumed_forced_mic;
    let effective = if hot.enabled { 1 } else { stereo_enum };
    crate::log_line(&format!(
        "[stereo] OpusEncoder::new: pt={pt} stereo_enum={stereo_enum}->{effective} forced_mic={consumed_forced_mic} native_stereo={native_stereo}"
    ));
    IN_VOICE_OPUS_ENCODER_NEW.with(|c| c.set(true));
    IN_NATIVE_STEREO_ENCODER_NEW.with(|c| c.set(native_stereo));
    let orig: FnOpusEncoderNew =
        std::mem::transmute(ORIG_OPUS_ENCODER_NEW.load(Ordering::Acquire));
    let ret = orig(out, pt, effective, cfg_ptr);
    IN_NATIVE_STEREO_ENCODER_NEW.with(|c| c.set(false));
    IN_VOICE_OPUS_ENCODER_NEW.with(|c| c.set(false));
    ret
}

unsafe extern "C" fn detour_opus_encoder_create(
    fs: i32,
    channels: i32,
    application: i32,
    error: *mut i32,
) -> *mut c_void {
    let hot = HotStereoCfg::load();
    let is_screenshare_native = IN_NATIVE_STEREO_ENCODER_NEW.with(|c| c.get());
    let is_voicemsg_new = IN_VOICEMSG_ENCODER_NEW.with(|c| c.get());

    let (eff_ch, eff_app) = if is_screenshare_native && !is_voicemsg_new {
        crate::plugins::stereo_screenshare::on_before_golive_create(fs, channels, application)
    } else {
        (channels, application)
    };

    let orig: FnOpusEncoderCreate =
        std::mem::transmute(ORIG_OPUS_ENCODER_CREATE.load(Ordering::Acquire));
    let st = orig(fs, eff_ch, eff_app, error);

    if !st.is_null() && eff_ch == 2 && fs == 48_000 {
        let ctl_addr = ORIG_OPUS_ENCODER_CTL.load(Ordering::Acquire);
        if is_voicemsg_new {
            // Tracked separately by raw_opus_encoder_new for Voice Messages.
        } else if is_screenshare_native {
            crate::plugins::stereo_screenshare::on_after_golive_create(st, fs, ctl_addr);
            crate::plugins::better_screenshare::on_after_golive_audio_create(st, fs, ctl_addr);
        } else if hot.enabled {
            track_stereo_encoder(st);
            LAST_APPLIED_GEN.store(CONFIG_GEN.load(Ordering::Acquire), Ordering::Release);
            if ctl_addr != 0 {
                let ctl: FnOpusEncoderCtl = std::mem::transmute(ctl_addr);
                let applied = apply_opus_ctls(ctl, st, &hot);
                crate::log_line(&format!(
                    "[stereo] opus_encoder_create (mic): st={st:?} fs={fs} ch={eff_ch} -> {applied}"
                ));
            }
        }
    }
    st
}

unsafe extern "C" fn detour_opus_encoder_ctl(
    st: *mut c_void,
    request: i32,
    mut arg1: usize,
    arg2: usize,
) -> i32 {
    let orig: FnOpusEncoderCtl =
        std::mem::transmute(ORIG_OPUS_ENCODER_CTL.load(Ordering::Acquire));

    let hot = HotStereoCfg::load();
    if hot.voice_msg_stereo && is_voicemsg_encoder(st) {
        match request {
            opus::OPUS_SET_BITRATE => arg1 = hot.voice_msg_bitrate_bps(),
            opus::OPUS_SET_DTX => arg1 = 0,
            opus::OPUS_SET_FORCE_CHANNELS => arg1 = 2,
            opus::OPUS_SET_FORCE_MODE if hot.celt => arg1 = opus::MODE_CELT_ONLY,
            opus::OPUS_SET_SIGNAL if hot.music => arg1 = opus::OPUS_SIGNAL_MUSIC,
            opus::OPUS_SET_MAX_BANDWIDTH | opus::OPUS_SET_BANDWIDTH => {
                arg1 = opus::OPUS_BANDWIDTH_FULLBAND;
            }
            opus::OPUS_SET_COMPLEXITY => arg1 = opus::COMPLEXITY,
            opus::OPUS_SET_LSB_DEPTH => arg1 = opus::LSB_DEPTH,
            _ => {}
        }
        return orig(st, request, arg1, arg2);
    }

    if is_tracked_stereo_encoder(st) {
        if request == opus::OPUS_SET_BITRATE && (6_000..=512_000).contains(&arg1) {
            LAST_DISCORD_BITRATE_BPS.store(arg1, Ordering::Release);
        }
        if hot.enabled {
            match request {
                opus::OPUS_SET_BITRATE if hot.bitrate_kbps > 0 => {
                    arg1 = (hot.bitrate_kbps.clamp(64, 510) as usize) * 1000;
                }
                opus::OPUS_SET_VBR if hot.cbr => arg1 = 0,
                opus::OPUS_SET_VBR_CONSTRAINT => arg1 = if hot.cbr { 0 } else { 1 },
                opus::OPUS_SET_DTX if hot.disable_dtx => arg1 = 0,
                opus::OPUS_SET_FORCE_CHANNELS => arg1 = 2,
                opus::OPUS_SET_FORCE_MODE if hot.celt => arg1 = opus::MODE_CELT_ONLY,
                opus::OPUS_SET_SIGNAL if hot.music => arg1 = opus::OPUS_SIGNAL_MUSIC,
                opus::OPUS_SET_MAX_BANDWIDTH | opus::OPUS_SET_BANDWIDTH if hot.fullband => {
                    arg1 = opus::OPUS_BANDWIDTH_FULLBAND;
                }
                opus::OPUS_SET_COMPLEXITY => arg1 = opus::COMPLEXITY,
                opus::OPUS_SET_LSB_DEPTH => arg1 = opus::LSB_DEPTH,
                opus::OPUS_SET_INBAND_FEC => arg1 = if hot.celt { 0 } else { 1 },
                _ => {}
            }
        }
    } else if let Some(overridden) =
        crate::plugins::stereo_screenshare::filter_opus_ctl(st, request, arg1)
            .or_else(|| crate::plugins::better_screenshare::filter_opus_ctl(st, request, arg1))
    {
        arg1 = overridden;
    }

    orig(st, request, arg1, arg2)
}

unsafe extern "C" fn detour_voice_processing_configure(
    out: *mut u8,
    stage: *mut u8,
    capture_channels: usize,
    sample_rate_enum: u8,
) -> *mut u8 {
    let hot = HotStereoCfg::load();
    if hot.want_stereo_capture() && !stage.is_null() && capture_channels >= 2 {
        let prev_67b = *stage.add(0x67b);
        let prev_67e = *stage.add(0x67e);
        if prev_67b == 0 || prev_67e != 0 {
            *stage.add(0x67b) = 1;
            *stage.add(0x67e) = 0;
            crate::log_line(&format!(
                "[stereo] VoiceProcessingStage::configure: ch={capture_channels} forced multi_channel_capture=1 collapse_mono=0 (was {prev_67b}/{prev_67e})"
            ));
        }
    }
    let orig: FnVoiceProcConfigure =
        std::mem::transmute(ORIG_VOICE_PROC_CONFIGURE.load(Ordering::Acquire));
    orig(out, stage, capture_channels, sample_rate_enum)
}

unsafe fn force_capture_stereo_format(this: *mut u8, dir: u8, site: &str) {
    if dir != 0 || this.is_null() {
        return;
    }
    let hot = HotStereoCfg::load();
    if !hot.want_stereo_capture() {
        return;
    }
    let sr_off = CAPTURE_SR_OFF.load(Ordering::Relaxed) as usize;
    let ch_off = CAPTURE_CH_OFF.load(Ordering::Relaxed) as usize;
    let sr = *(this.add(sr_off) as *const u32);
    let ch_ptr = this.add(ch_off) as *mut u16;
    let prev_ch = *ch_ptr;
    if (8_000..=192_000).contains(&sr) && prev_ch == 1 {
        *ch_ptr = 2;
        LAST_CAPTURE_CH.store(2, Ordering::Relaxed);
        crate::log_line(&format!(
            "[stereo] {site}(capture): forced capture_format channels 1 -> 2 (sr={sr} Hz, off=+0x{ch_off:x})"
        ));
    } else {
        LAST_CAPTURE_CH.store(prev_ch as u32, Ordering::Relaxed);
    }
}

unsafe extern "C" fn detour_audio_dev_open(this: *mut u8, dir: u8) {
    force_capture_stereo_format(this, dir, "AudioDeviceManager::open_device");
    let orig: FnAudioDevOpen =
        std::mem::transmute(ORIG_AUDIO_DEV_OPEN.load(Ordering::Acquire));
    orig(this, dir);
}

unsafe extern "C" fn detour_audio_dev_reopen(this: *mut u8, dir: u8, a3: usize, a4: usize) {
    force_capture_stereo_format(this, dir, "AudioDeviceManager::reopen_device");
    let orig: FnAudioDevReopen =
        std::mem::transmute(ORIG_AUDIO_DEV_REOPEN.load(Ordering::Acquire));
    orig(this, dir, a3, a4);
}

/// Downmixes 2ch stereo capture frames (960/1920 floats) -> 1ch mono (480/960 floats)
/// whenever pushed into a 1ch (`tap.channels == 1`) `TapProducer` with `ts == 0`
/// (Discord's local Mic Test voice monitor), fixing half-speed deep pitch during self-test.
unsafe extern "C" fn detour_tap_producer_push(
    tap: *mut u8,
    samples: *const f32,
    samples_len: usize,
    ts: u64,
) {
    let orig: FnTapProducerPush =
        std::mem::transmute(ORIG_TAP_PRODUCER_PUSH.load(Ordering::Acquire));

    if ts == 0
        && !tap.is_null()
        && !samples.is_null()
        && (samples_len == 960 || samples_len == 1920)
    {
        let ch_off = TAP_CH_OFF.load(Ordering::Relaxed) as usize;
        let tap_ch = *(tap.add(ch_off) as *const u16);
        if tap_ch == 1 {
            let frames = samples_len / 2;
            let mut mono_buf = [0.0f32; 960];
            let src = std::slice::from_raw_parts(samples, samples_len);
            for i in 0..frames {
                mono_buf[i] = 0.5 * (src[i * 2] + src[i * 2 + 1]);
            }
            if TAP_DOWNMIX_COUNT.fetch_add(1, Ordering::Relaxed) == 0 {
                crate::log_line(&format!(
                    "[stereo] TapProducer::push: downmixing 2ch ({samples_len}) -> 1ch ({frames}) for mono Mic Test tap"
                ));
            }
            orig(tap, mono_buf.as_ptr(), frames, ts);
            return;
        }
    }

    orig(tap, samples, samples_len, ts);
}

unsafe extern "C" fn detour_apm_process_capture(
    out: *mut u8,
    apm: *mut u8,
    samples_ptr: *mut f32,
    samples_len: usize,
    meta: *const u8,
) -> *mut u8 {
    let orig: FnApmProcessCapture =
        std::mem::transmute(ORIG_APM_PROCESS_CAPTURE.load(Ordering::Acquire));

    let hot = HotStereoCfg::load();
    if !hot.want_stereo_capture() || apm.is_null() || samples_ptr.is_null() {
        return orig(out, apm, samples_ptr, samples_len, meta);
    }

    let capture_ch = *(apm.add(0x488) as *const usize);
    let is_stereo_buf = samples_len == 960 || samples_len == 1920;
    let effective_ch = if is_stereo_buf { 2 } else { capture_ch as u32 };
    LAST_CAPTURE_CH.store(effective_ch, Ordering::Relaxed);

    let mut raw_stereo = [0.0f32; 1920];
    let guard_stereo = hot.apm_guard && is_stereo_buf;
    let mut in_metrics = (0.0f32, 0.0f32, 0.0f32);

    if guard_stereo {
        let slice = std::slice::from_raw_parts(samples_ptr, samples_len);
        raw_stereo[..samples_len].copy_from_slice(slice);
        in_metrics = stereo_metrics(&raw_stereo[..samples_len]);
    }

    let ret = orig(out, apm, samples_ptr, samples_len, meta);

    if guard_stereo {
        let out_slice = std::slice::from_raw_parts_mut(samples_ptr, samples_len);
        let out_metrics = stereo_metrics(out_slice);
        if in_metrics.2 > 1e-5
            && out_metrics.2 < in_metrics.2 * 0.05
            && (out_metrics.0 > 1e-5 || out_metrics.1 > 1e-5)
        {
            out_slice.copy_from_slice(&raw_stereo[..samples_len]);
            APM_RESTORED_COUNT.fetch_add(1, Ordering::Relaxed);
        }
    }

    ret
}

unsafe extern "C" fn detour_opus_encode_float(
    st: *mut c_void,
    pcm: *const f32,
    frame_size: i32,
    data: *mut u8,
    max_data_bytes: i32,
) -> i32 {
    let orig: FnOpusEncodeFloat =
        std::mem::transmute(ORIG_OPUS_ENCODE_FLOAT.load(Ordering::Acquire));

    let tracked = is_tracked_stereo_encoder(st);
    let hot = HotStereoCfg::load();

    if tracked {
        let cfg_gen = CONFIG_GEN.load(Ordering::Acquire);
        if cfg_gen != LAST_APPLIED_GEN.load(Ordering::Relaxed) {
            LAST_APPLIED_GEN.store(cfg_gen, Ordering::Release);
            let ctl_addr = ORIG_OPUS_ENCODER_CTL.load(Ordering::Acquire);
            if ctl_addr != 0 {
                let ctl: FnOpusEncoderCtl = std::mem::transmute(ctl_addr);
                let applied = apply_opus_ctls(ctl, st, &hot);
                crate::log_line(&format!("[stereo] live mid-call Opus update: {applied}"));
            }
        }
    }

    let mut boosted_buf = [0.0f32; 5760];
    let mut effective_pcm = pcm;
    let mut clipped_any = false;

    if tracked && !pcm.is_null() && frame_size > 0 && frame_size <= 2880 {
        let frames = frame_size as usize;
        let sample_count = frames * 2;
        let src = std::slice::from_raw_parts(pcm, sample_count);
        let target_gain = if hot.enabled {
            f32::from_bits(GAIN_MULT_BITS.load(Ordering::Relaxed))
        } else {
            1.0
        };
        let prev_gain = f32::from_bits(LAST_APPLIED_GAIN_BITS.load(Ordering::Relaxed));
        let dsp = if hot.enabled {
            HotDspConfig::load()
        } else {
            HotDspConfig::default_passthrough()
        };
        let ramping = (target_gain - prev_gain).abs() > 1e-4;
        let need_process = dsp.is_active() || ramping || (target_gain - 1.0).abs() > 1e-4;

        let active_samples: &[f32] = if need_process {
            let state_lock = DSP_STATE.get_or_init(|| Mutex::new(DspState::new()));
            if let Ok(mut state) = state_lock.lock() {
                let res = state.process_frame(
                    src,
                    &mut boosted_buf[..sample_count],
                    frames,
                    &dsp,
                    prev_gain,
                    target_gain,
                );
                clipped_any = res.clipped;
                LAST_GATE_CLOSED.store(res.gate_closed, Ordering::Relaxed);
                if ramping {
                    LAST_APPLIED_GAIN_BITS.store(target_gain.to_bits(), Ordering::Relaxed);
                }
                effective_pcm = boosted_buf.as_ptr();
                &boosted_buf[..sample_count]
            } else {
                src
            }
        } else {
            LAST_GATE_CLOSED.store(false, Ordering::Relaxed);
            src
        };

        let metrics = stereo_metrics(active_samples);
        let peak_max = metrics.0.max(metrics.1);
        if peak_max > 2e-4 {
            let is_stereo = metrics.2 > 1e-4 || metrics.2 > peak_max * 0.02;
            LAST_TRUE_STEREO.store(is_stereo, Ordering::Relaxed);
        }
    }

    if !tracked {
        let ctl_addr = ORIG_OPUS_ENCODER_CTL.load(Ordering::Acquire);
        if let Some(tone_pcm) = crate::plugins::stereo_screenshare::on_opus_encode_float(
            st,
            pcm,
            frame_size,
            ctl_addr,
            &mut boosted_buf,
        ) {
            effective_pcm = tone_pcm;
        }
        crate::plugins::better_screenshare::maybe_sync_golive_audio_bitrate(st, ctl_addr);
    }

    let nbytes = orig(st, effective_pcm, frame_size, data, max_data_bytes);

    if !tracked {
        crate::plugins::stereo_screenshare::on_opus_encode_done(st, nbytes);
    }

    if tracked {
        let st_addr = st as usize;
        if LOGGED_FIRST_FRAME_ENC.swap(st_addr, Ordering::AcqRel) != st_addr {
            crate::log_line(&format!(
                "[stereo] first mic frame: st={st:?} frame_size={frame_size} max_data_bytes={max_data_bytes} nbytes={nbytes} target_br={}k",
                hot.effective_mic_bitrate_bps() / 1000
            ));
        }
        if nbytes < 0 && ENCODE_ERR_LOGGED.fetch_add(1, Ordering::Relaxed) < 8 {
            crate::log_line(&format!(
                "[stereo] WARN: opus_encode_float returned {nbytes} (frame_size={frame_size} max_data_bytes={max_data_bytes} target_br={}k)",
                hot.effective_mic_bitrate_bps() / 1000
            ));
        }
    }

    if tracked && nbytes > 0 {
        let now = GetTickCount64();
        LAST_FRAME_BYTES.store(nbytes as u32, Ordering::Relaxed);
        LAST_ENCODE_TICK.store(now, Ordering::Release);
        if clipped_any {
            LAST_CLIP_TICK.store(now, Ordering::Release);
        }
    }

    nbytes
}

// ============================================================================
// Self-Mic Test (True Stereo Loopback) & Voice Messages (Stereo Ogg/Opus) Detours
// ============================================================================

#[inline]
fn loopback_hooks_ready() -> bool {
    ORIG_TAP_CONSUMER_READ.load(Ordering::Acquire) != 0
        && ORIG_MIX_INTO_OUTPUT.load(Ordering::Acquire) != 0
        && ORIG_MIX_MONO_CONST_GAIN.load(Ordering::Acquire) != 0
}

#[inline]
fn voicemsg_hooks_ready() -> bool {
    ORIG_RAW_OPUS_ENCODER_NEW.load(Ordering::Acquire) != 0
        && ORIG_OGG_OPUS_WRITER_NEW.load(Ordering::Acquire) != 0
        && ORIG_RAW_OPUS_ENCODE_FLOAT.load(Ordering::Acquire) != 0
        && ORIG_TAP_CONSUMER_READ.load(Ordering::Acquire) != 0
}

/// Runs Phoenix Stereo DSP on an isolated `DspState` (Self-Mic Test or Voice Messages)
/// without sharing filter state with active voice calls.
#[inline]
fn apply_isolated_stereo_dsp(
    src: &[f32],
    dst: &mut [f32],
    scratch_out: &mut [f32],
    dsp_state: &mut DspState,
    last_gain: &mut f32,
    frames: usize,
    hot: &HotStereoCfg,
) {
    let n = frames * 2;
    if hot.enabled {
        let target_gain = f32::from_bits(GAIN_MULT_BITS.load(Ordering::Relaxed));
        let prev_gain = *last_gain;
        let dsp = HotDspConfig::load();
        let need = dsp.is_active()
            || (target_gain - prev_gain).abs() > 1e-4
            || (target_gain - 1.0).abs() > 1e-4;
        if need {
            let _ = dsp_state.process_frame(
                &src[..n],
                &mut scratch_out[..n],
                frames,
                &dsp,
                prev_gain,
                target_gain,
            );
            *last_gain = target_gain;
            dst[..n].copy_from_slice(&scratch_out[..n]);
            return;
        }
    }
    dst[..n].copy_from_slice(&src[..n]);
}

/// Claims a pending TLS stereo Self-Mic Test frame if `src_buf` matches the loopback read buffer.
#[inline]
fn take_tls_loopback_stereo(src_buf: *const f32, dst: &mut [f32; 960]) -> Option<usize> {
    TLS_STEREO_SCRATCH.with(|cell| {
        let mut s = cell.borrow_mut();
        if s.lb_ready && src_buf as usize == s.lb_src && s.lb_len <= dst.len() {
            let len = s.lb_len;
            dst[..len].copy_from_slice(&s.lb_buf[..len]);
            s.lb_ready = false;
            Some(len)
        } else {
            None
        }
    })
}

unsafe fn apply_voicemsg_opus_ctls(ctl: FnOpusEncoderCtl, st: *mut c_void, hot: &HotStereoCfg) {
    let _ = ctl(st, opus::OPUS_SET_FORCE_CHANNELS, 2, 0);
    let _ = ctl(st, opus::OPUS_SET_BITRATE, hot.voice_msg_bitrate_bps(), 0);
    if hot.celt {
        let _ = ctl(st, opus::OPUS_SET_FORCE_MODE, opus::MODE_CELT_ONLY, 0);
    }
    if hot.music {
        let _ = ctl(st, opus::OPUS_SET_SIGNAL, opus::OPUS_SIGNAL_MUSIC, 0);
    }
    let _ = ctl(st, opus::OPUS_SET_MAX_BANDWIDTH, opus::OPUS_BANDWIDTH_FULLBAND, 0);
    let _ = ctl(st, opus::OPUS_SET_BANDWIDTH, opus::OPUS_BANDWIDTH_FULLBAND, 0);
    let _ = ctl(st, opus::OPUS_SET_DTX, 0, 0);
    let _ = ctl(st, opus::OPUS_SET_COMPLEXITY, opus::COMPLEXITY, 0);
    let _ = ctl(st, opus::OPUS_SET_LSB_DEPTH, opus::LSB_DEPTH, 0);
}

/// Upgrades capture taps (`point == 1, channels == 1`) to `channels == 2` so true 48 kHz
/// interleaved L/R stereo flows through the tap ring buffer without mono downmix:
///   - `buffer_ms == 200`: Self-Mic Test loopback ring
///   - `buffer_ms == 2000`: Voice Message recorder ring (`VoiceRecorder::start`)
unsafe extern "C" fn detour_create_tap(
    out: *mut u8,
    point: u8,
    mut channels: u16,
    buffer_ms: u32,
) -> *mut u8 {
    let hot = HotStereoCfg::load();
    if point == 1 && channels == 1 {
        if hot.mic_test_stereo && loopback_hooks_ready() && buffer_ms == 200 {
            channels = 2;
            crate::log_line(
                "[stereo_mictest] create_tap(loopback): upgraded Mic Test tap channels 1 -> 2 (200ms stereo ring)",
            );
        } else if hot.voice_msg_stereo && voicemsg_hooks_ready() && buffer_ms == 2000 {
            channels = 2;
            crate::log_line(
                "[stereo_voicemsg] create_tap(voice_msg): upgraded Voice Message tap channels 1 -> 2 (2000ms stereo ring)",
            );
        }
    }
    let orig: FnCreateTap = std::mem::transmute(ORIG_CREATE_TAP.load(Ordering::Acquire));
    orig(out, point, channels, buffer_ms)
}

/// Intercepts the two `TapConsumer::read` consumers in `discord_media_core.dll`:
///   1. Self-Mic Test loopback (`len == 480`, `tap_ch == 2`): reads full `960` stereo floats
///      into TLS, runs isolated Phoenix Stereo DSP, and hands off to the stereo output mixer.
///   2. Voice Message writer (`tap_ch == 2`, `len <= 1920`, or mono fallback `len == 960`):
///      captures the interleaved 20ms stereo frame before Discord's mono waveform downmix.
unsafe extern "C" fn detour_tap_consumer_read(
    consumer: *mut u8,
    dst: *mut f32,
    len: usize,
) -> bool {
    let orig: FnTapConsumerRead =
        std::mem::transmute(ORIG_TAP_CONSUMER_READ.load(Ordering::Acquire));
    if consumer.is_null() || dst.is_null() {
        return orig(consumer, dst, len);
    }

    let ch_off = TAP_CONSUMER_CH_OFF.load(Ordering::Relaxed) as usize;
    let tap_ch = *(consumer.add(ch_off) as *const u16);
    let hot = HotStereoCfg::load();

    // Case 1: Self-Mic Test loopback consumer (render thread requests 480 mono floats; stereo is 960)
    if tap_ch == 2 && len == 480 {
        let mut raw = [0.0f32; 960];
        let ok = orig(consumer, raw.as_mut_ptr(), 960);
        TLS_STEREO_SCRATCH.with(|cell| {
            let mut s = cell.borrow_mut();
            if ok {
                let TlsStereoScratch {
                    lb_buf,
                    lb_dsp,
                    lb_dsp_out,
                    lb_last_gain,
                    ..
                } = &mut *s;
                apply_isolated_stereo_dsp(&raw, lb_buf, lb_dsp_out, lb_dsp, lb_last_gain, 480, &hot);
                s.lb_ready = true;
                s.lb_src = dst as usize;
                s.lb_len = 960;
            } else {
                s.lb_ready = false;
            }
        });
        return ok;
    }

    // Case 2: Voice Message writer thread reading 20ms frame (`tap_ch == 2` up to `1920`, or mono fallback `960`)
    let ok = orig(consumer, dst, len);
    if ok
        && hot.voice_msg_stereo
        && ((tap_ch == 2 && len > 0 && len <= 1920 && (len & 1) == 0 && len != 480)
            || (tap_ch == 1 && len == 960))
    {
        let slice = std::slice::from_raw_parts(dst, len);
        TLS_STEREO_SCRATCH.with(|cell| {
            let mut s = cell.borrow_mut();
            if tap_ch == 2 {
                s.vm_buf[..len].copy_from_slice(slice);
                if len < 1920 {
                    s.vm_buf[len..1920].fill(0.0);
                }
            } else {
                for i in 0..960 {
                    let v = slice[i];
                    s.vm_buf[i * 2] = v;
                    s.vm_buf[i * 2 + 1] = v;
                }
            }
            s.vm_ready = true;
        });
    }
    ok
}

/// Steady-state Mic Test loopback output mixer (`prev_gain == target_gain`).
/// Redirects our TLS stereo buffer straight into Discord's native SIMD stereo->stereo mixer.
unsafe extern "C" fn detour_mix_mono_const_gain(
    mode: u8,
    out_buf: *mut f32,
    out_len: usize,
    src_buf: *const f32,
    src_len: usize,
    gain_pair: u64,
) {
    let mut local_stereo = [0.0f32; 960];
    if let Some(stereo_len) = take_tls_loopback_stereo(src_buf, &mut local_stereo) {
        let mix_addr = ORIG_MIX_INTO_OUTPUT.load(Ordering::Acquire);
        if mix_addr != 0 {
            let gain = f32::from_bits(gain_pair as u32);
            let orig_mix: FnMixIntoOutput = std::mem::transmute(mix_addr);
            if STEREO_MIC_TEST_FRAMES.fetch_add(1, Ordering::Relaxed) == 0 {
                crate::log_line(
                    "[stereo_mictest] Active: mixing true 48 kHz 2ch stereo into Mic Test output!",
                );
            }
            orig_mix(mode, out_buf, out_len, local_stereo.as_ptr(), stereo_len, 2, 2, gain, gain);
            return;
        }
    }

    let orig: FnMixMonoConstGain =
        std::mem::transmute(ORIG_MIX_MONO_CONST_GAIN.load(Ordering::Acquire));
    orig(mode, out_buf, out_len, src_buf, src_len, gain_pair);
}

/// Gain-ramp / first-frame Mic Test loopback output mixer.
unsafe extern "C" fn detour_mix_into_output(
    mode: u8,
    out_buf: *mut f32,
    out_len: usize,
    src_buf: *const f32,
    src_len: usize,
    src_ch: usize,
    out_ch: usize,
    prev_gain: f32,
    target_gain: f32,
) {
    let orig: FnMixIntoOutput = std::mem::transmute(ORIG_MIX_INTO_OUTPUT.load(Ordering::Acquire));
    if src_ch == 1 {
        let mut local_stereo = [0.0f32; 960];
        if let Some(stereo_len) = take_tls_loopback_stereo(src_buf, &mut local_stereo) {
            STEREO_MIC_TEST_FRAMES.fetch_add(1, Ordering::Relaxed);
            orig(
                mode,
                out_buf,
                out_len,
                local_stereo.as_ptr(),
                stereo_len,
                2,
                out_ch,
                prev_gain,
                target_gain,
            );
            return;
        }
    }

    orig(mode, out_buf, out_len, src_buf, src_len, src_ch, out_ch, prev_gain, target_gain);
}

/// Upgrades `VoiceRecorder::start`'s `opus::Encoder::new(48kHz, Mono, Voip)` -> `(48kHz, Stereo, Audio)`.
unsafe extern "C" fn detour_raw_opus_encoder_new(
    out: *mut u8,
    sr_enum: u8,
    ch_enum: u8,
    app_enum: u8,
) -> *mut u8 {
    let orig: FnRawOpusEncoderNew =
        std::mem::transmute(ORIG_RAW_OPUS_ENCODER_NEW.load(Ordering::Acquire));
    let from_voice_call = IN_VOICE_OPUS_ENCODER_NEW.with(|c| c.get());
    let hot = HotStereoCfg::load();

    if !from_voice_call
        && hot.voice_msg_stereo
        && voicemsg_hooks_ready()
        && sr_enum == 4
        && ch_enum == 0
        && app_enum == 0
    {
        IN_VOICEMSG_ENCODER_NEW.with(|c| c.set(true));
        let ret = orig(out, sr_enum, 1 /* Stereo */, 1 /* Audio */);
        IN_VOICEMSG_ENCODER_NEW.with(|c| c.set(false));

        if !out.is_null() && *out.add(0x32) == 1 {
            let raw_st = *(out.add(0x28) as *const *mut c_void);
            if !raw_st.is_null() {
                track_voicemsg_encoder(raw_st);
                let ctl_addr = ORIG_OPUS_ENCODER_CTL.load(Ordering::Acquire);
                if ctl_addr != 0 {
                    let ctl: FnOpusEncoderCtl = std::mem::transmute(ctl_addr);
                    apply_voicemsg_opus_ctls(ctl, raw_st, &hot);
                }
                crate::log_line(&format!(
                    "[stereo_voicemsg] Created 2ch stereo Voice Message Opus encoder @ {raw_st:?} (br={}kbps)",
                    hot.voice_msg_bitrate_kbps
                ));
            }
        }
        return ret;
    }

    orig(out, sr_enum, ch_enum, app_enum)
}

/// Patches `OggOpusHeaderConfig.channels` (`1 -> 2`) so the `.ogg` voice message carries a
/// standard RFC 7845 stereo `OpusHead` (`channels = 2`).
unsafe extern "C" fn detour_ogg_opus_writer_new(
    out: *mut u8,
    writer: *mut u8,
    serial: u32,
    header_cfg: *mut u8,
) -> *mut u8 {
    let hot = HotStereoCfg::load();
    if hot.voice_msg_stereo && voicemsg_hooks_ready() && !header_cfg.is_null() {
        let off = OGG_HEADER_CH_OFF.load(Ordering::Relaxed) as usize;
        let ch_ptr = header_cfg.add(off);
        if *ch_ptr == 1 {
            *ch_ptr = 2;
            crate::log_line("[stereo_voicemsg] OggOpusWriter::new: set OpusHead channels 1 -> 2");
        }
    }
    let orig: FnOggOpusWriterNew =
        std::mem::transmute(ORIG_OGG_OPUS_WRITER_NEW.load(Ordering::Acquire));
    orig(out, writer, serial, header_cfg)
}

/// Feeds our stashed 1920-float interleaved stereo frame (plus optional isolated Phoenix Stereo DSP)
/// into `opus::Encoder::encode_float` for tracked Voice Message stereo encoders instead of the
/// 960-float mono downmix, and uses 1920-float silence during the end-of-recording flush.
unsafe extern "C" fn detour_raw_opus_encode_float(
    out: *mut u8,
    enc: *mut u8,
    pcm_ptr: *const f32,
    pcm_len: usize,
    out_buf: *mut u8,
    out_cap: usize,
) -> *mut u8 {
    let orig: FnRawOpusEncodeFloat =
        std::mem::transmute(ORIG_RAW_OPUS_ENCODE_FLOAT.load(Ordering::Acquire));
    if !enc.is_null() && *enc.add(0x32) == 1 && pcm_len == 960 {
        let raw_st = *(enc.add(0x28) as *const *mut c_void);
        if is_voicemsg_encoder(raw_st) {
            let hot = HotStereoCfg::load();
            let mut local_stereo = [0.0f32; 1920];
            let has_frame = TLS_STEREO_SCRATCH.with(|cell| {
                let mut s = cell.borrow_mut();
                if !s.vm_ready {
                    return false;
                }
                s.vm_ready = false;
                let TlsStereoScratch {
                    vm_buf,
                    vm_dsp,
                    vm_dsp_out,
                    vm_last_gain,
                    ..
                } = &mut *s;
                apply_isolated_stereo_dsp(
                    vm_buf,
                    &mut local_stereo,
                    vm_dsp_out,
                    vm_dsp,
                    vm_last_gain,
                    960,
                    &hot,
                );
                true
            });

            if has_frame {
                if STEREO_VOICEMSG_FRAMES.fetch_add(1, Ordering::Relaxed) == 0 {
                    let (pl, pr, pd) = stereo_metrics(&local_stereo);
                    crate::log_line(&format!(
                        "[stereo_voicemsg] Encoding true 48 kHz 2ch stereo Ogg/Opus voice message frames (L={pl:.3} R={pr:.3} diff={pd:.3})!"
                    ));
                }
                return orig(out, enc, local_stereo.as_ptr(), 1920, out_buf, out_cap);
            }
            return orig(out, enc, ZERO_STEREO_1920.as_ptr(), 1920, out_buf, out_cap);
        }
    }

    orig(out, enc, pcm_ptr, pcm_len, out_buf, out_cap)
}

// ============================================================================
// Offline Verification & Runtime Initialization
// ============================================================================

/// Resolves all stereo, Mic Test loopback, and Voice Message hooks on a disk or live `PeView` (`--verify`).
pub fn verify_signatures(pe: &PeView) -> Vec<(&'static str, Option<u32>)> {
    let r = resolve_hooks(pe);
    let mut out = vec![
        ("opus_encoder_ctl", r.opus_encoder_ctl),
        ("opus_encode_float", r.opus_encode_float),
        ("opus_encoder_create", r.opus_encoder_create),
        ("OpusEncoder::new", r.opus_encoder_new),
        ("Conn::set_codecs", r.conn_set_codecs),
        ("VoiceProcessingStage::configure", r.voice_proc_configure),
        ("AudioProcessing::process_capture", r.apm_process_capture),
        ("AudioDeviceManager::open_device", r.audio_dev_open),
        ("AudioDeviceManager::reopen_device", r.audio_dev_reopen),
    ];
    if r.tap_producer_push.is_some() {
        out.push(("TapProducer::push", r.tap_producer_push));
        out.push(("opus::Encoder::new (VoiceMsg)", r.raw_opus_encoder_new));
        out.push(("opus::Encoder::encode_float", r.raw_opus_encode_float));
        out.push(("OggOpusWriter::new (OpusHead)", r.ogg_opus_writer_new));
        out.push(("audio_pipeline::create_tap", r.create_tap));
        out.push(("TapConsumer::read", r.tap_consumer_read));
        out.push(("mix_into_output (Loopback)", r.mix_into_output));
        out.push(("mix_mono_const_gain (Loopback)", r.mix_mono_const_gain));
    }
    out
}

/// Initializes Phoenix Stereo on the module hosting the audio engine:
/// - Official Phoenix 2.0: `discord_media_core.dll` (watched lazily if not yet loaded)
/// - Legacy Beta (`0.1.0.2208`): `Discord.exe` directly
pub unsafe fn init(exe_base: usize, exe_pe: &PeView, cfg: &LeetcordConfig) {
    HOT_STEREO_CFG.store(HotStereoCfg::pack(cfg), Ordering::Release);
    HotDspConfig::store_from(cfg);
    GAIN_MULT_BITS.store(db_to_linear(cfg.stereo_gain_db).to_bits(), Ordering::Release);

    // Guard against double-hooking if the standalone phoenix_stereo_hook.dll is still loaded
    let legacy_name: Vec<u16> = "phoenix_stereo_hook.dll\0".encode_utf16().collect();
    if GetModuleHandleW(legacy_name.as_ptr()) != 0 {
        LEGACY_CONFLICT.store(true, Ordering::Release);
        crate::log_line(
            "[stereo] WARN: standalone phoenix_stereo_hook.dll is already loaded in this process - \
             skipping duplicate hooks. Restart Discord Phoenix once to use Leetcord's built-in Stereo.",
        );
        return;
    }

    // 1. Prefer `discord_media_core.dll` if already loaded (official Phoenix 2.0)
    let media_name: Vec<u16> = "discord_media_core.dll\0".encode_utf16().collect();
    let media_base = GetModuleHandleW(media_name.as_ptr()) as usize;
    if media_base != 0 {
        if let Some(media_pe) = PeView::from_loaded_module(media_base) {
            install_on_module("discord_media_core.dll", media_base, &media_pe, cfg);
            return;
        }
    }

    // 2. Check if audio engine is embedded in `Discord.exe` (legacy Beta 0.1.0.2208)
    let exe_res = resolve_hooks(exe_pe);
    if exe_res.opus_encoder_new.is_some() {
        install_resolved("Discord.exe", exe_base, exe_res, cfg);
        return;
    }

    // 3. Official Phoenix 2.0 loads `discord_media_core.dll` lazily on first voice join / settings open.
    //    Wait cleanly in background with no timeout until it loads (or process shuts down).
    WAITING_MEDIA.store(true, Ordering::Release);
    crate::log_line(
        "[stereo] discord_media_core.dll not loaded yet - waiting in background for voice engine...",
    );
    let cfg_copy = cfg.clone();
    std::thread::spawn(move || {
        let name: Vec<u16> = "discord_media_core.dll\0".encode_utf16().collect();
        let mut ticks: u32 = 0;
        while !crate::is_shutdown_requested() {
            let sleep_ms = if ticks < 40 { 250 } else { 500 };
            std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
            ticks = ticks.saturating_add(1);
            let base = GetModuleHandleW(name.as_ptr()) as usize;
            if base != 0 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                WAITING_MEDIA.store(false, Ordering::Release);
                if let Some(pe) = PeView::from_loaded_module(base) {
                    install_on_module("discord_media_core.dll", base, &pe, &cfg_copy);
                }
                return;
            }
        }
        WAITING_MEDIA.store(false, Ordering::Release);
    });
}

unsafe fn install_on_module(mod_name: &str, base: usize, pe: &PeView, cfg: &LeetcordConfig) {
    let res = resolve_hooks(pe);
    install_resolved(mod_name, base, res, cfg);
    crate::plugins::better_screenshare::install_on_media_core(mod_name, base, pe, cfg);
}

unsafe fn install_resolved(mod_name: &str, base: usize, res: ResolvedStereo, cfg: &LeetcordConfig) {
    CAPTURE_SR_OFF.store(res.capture_sr_off, Ordering::Release);
    CAPTURE_CH_OFF.store(res.capture_ch_off, Ordering::Release);
    TAP_CH_OFF.store(res.tap_ch_off, Ordering::Release);
    TAP_CONSUMER_CH_OFF.store(res.tap_consumer_ch_off, Ordering::Release);
    OGG_HEADER_CH_OFF.store(res.ogg_header_ch_off, Ordering::Release);

    let is_phoenix_2 = mod_name.eq_ignore_ascii_case("discord_media_core.dll");
    let expected_total: u32 = if is_phoenix_2 { 17 } else { 9 };
    HOOKS_TOTAL_COUNT.store(expected_total, Ordering::Release);

    let specs: &[(&str, Option<u32>, usize, &AtomicUsize, bool)] = &[
        (
            "opus_encoder_ctl",
            res.opus_encoder_ctl,
            detour_opus_encoder_ctl as *const () as usize,
            &ORIG_OPUS_ENCODER_CTL,
            true,
        ),
        (
            "opus_encode_float",
            res.opus_encode_float,
            detour_opus_encode_float as *const () as usize,
            &ORIG_OPUS_ENCODE_FLOAT,
            true,
        ),
        (
            "opus_encoder_create",
            res.opus_encoder_create,
            detour_opus_encoder_create as *const () as usize,
            &ORIG_OPUS_ENCODER_CREATE,
            true,
        ),
        (
            "OpusEncoder::new",
            res.opus_encoder_new,
            detour_opus_encoder_new as *const () as usize,
            &ORIG_OPUS_ENCODER_NEW,
            true,
        ),
        (
            "Conn::set_codecs",
            res.conn_set_codecs,
            detour_conn_set_codecs as *const () as usize,
            &ORIG_CONN_SET_CODECS,
            true,
        ),
        (
            "VoiceProcessingStage::configure",
            res.voice_proc_configure,
            detour_voice_processing_configure as *const () as usize,
            &ORIG_VOICE_PROC_CONFIGURE,
            true,
        ),
        (
            "AudioProcessing::process_capture",
            res.apm_process_capture,
            detour_apm_process_capture as *const () as usize,
            &ORIG_APM_PROCESS_CAPTURE,
            true,
        ),
        (
            "AudioDeviceManager::open_device",
            res.audio_dev_open,
            detour_audio_dev_open as *const () as usize,
            &ORIG_AUDIO_DEV_OPEN,
            true,
        ),
        (
            "AudioDeviceManager::reopen_device",
            res.audio_dev_reopen,
            detour_audio_dev_reopen as *const () as usize,
            &ORIG_AUDIO_DEV_REOPEN,
            true,
        ),
        (
            "TapProducer::push",
            res.tap_producer_push,
            detour_tap_producer_push as *const () as usize,
            &ORIG_TAP_PRODUCER_PUSH,
            is_phoenix_2,
        ),
        (
            "opus::Encoder::new (VoiceMsg)",
            res.raw_opus_encoder_new,
            detour_raw_opus_encoder_new as *const () as usize,
            &ORIG_RAW_OPUS_ENCODER_NEW,
            is_phoenix_2,
        ),
        (
            "opus::Encoder::encode_float",
            res.raw_opus_encode_float,
            detour_raw_opus_encode_float as *const () as usize,
            &ORIG_RAW_OPUS_ENCODE_FLOAT,
            is_phoenix_2,
        ),
        (
            "OggOpusWriter::new (OpusHead)",
            res.ogg_opus_writer_new,
            detour_ogg_opus_writer_new as *const () as usize,
            &ORIG_OGG_OPUS_WRITER_NEW,
            is_phoenix_2,
        ),
        (
            "audio_pipeline::create_tap",
            res.create_tap,
            detour_create_tap as *const () as usize,
            &ORIG_CREATE_TAP,
            is_phoenix_2,
        ),
        (
            "TapConsumer::read",
            res.tap_consumer_read,
            detour_tap_consumer_read as *const () as usize,
            &ORIG_TAP_CONSUMER_READ,
            is_phoenix_2,
        ),
        (
            "mix_into_output (Loopback)",
            res.mix_into_output,
            detour_mix_into_output as *const () as usize,
            &ORIG_MIX_INTO_OUTPUT,
            is_phoenix_2,
        ),
        (
            "mix_mono_const_gain (Loopback)",
            res.mix_mono_const_gain,
            detour_mix_mono_const_gain as *const () as usize,
            &ORIG_MIX_MONO_CONST_GAIN,
            is_phoenix_2,
        ),
    ];

    let mut installed = 0u32;
    for &(name, rva_opt, detour_addr, orig_slot, required) in specs {
        let Some(rva) = rva_opt else {
            if required {
                crate::log_line(&format!("[stereo] WARN: could not resolve '{name}' in {mod_name}"));
            }
            continue;
        };
        let target = base + rva as usize;
        match detour::install_hook(target, detour_addr) {
            Ok(h) => {
                orig_slot.store(h.trampoline, Ordering::Release);
                installed += 1;
            }
            Err(e) => {
                crate::log_line(&format!("[stereo] ERROR hooking {name} in {mod_name}: {e}"));
            }
        }
    }

    HOOKS_ACTIVE.store(installed, Ordering::Release);
    let mic_br = if cfg.stereo_bitrate_kbps == 0 {
        "auto".to_string()
    } else {
        format!("{}k", cfg.stereo_bitrate_kbps)
    };
    crate::log_line(&format!(
        "[stereo] Ready in {mod_name}: {installed}/{expected_total} hooks active (capture_fmt=+0x{:x}/+0x{:x}, tap_ch=+0x{:x}/+0x{:x}, ogg_ch=+0x{:x}, enabled={}, br={mic_br}, cbr={}, mic_test_stereo={}, voicemsg_stereo={}@{}k, gain={:+}dB).",
        res.capture_sr_off,
        res.capture_ch_off,
        res.tap_ch_off,
        res.tap_consumer_ch_off,
        res.ogg_header_ch_off,
        cfg.stereo_enabled,
        cfg.stereo_cbr,
        cfg.stereo_mic_test,
        cfg.stereo_voice_messages,
        cfg.stereo_voice_message_bitrate_kbps,
        cfg.stereo_gain_db
    ));
}

#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount64() -> u64;
    fn GetModuleHandleW(name: *const u16) -> isize;
}
