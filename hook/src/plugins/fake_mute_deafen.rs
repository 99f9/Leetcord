//! Leetcord Built-in Plugin: Fake Mute & Deafen
//!
//! Syncs natively with Discord Phoenix's own Mute and Deafen buttons:
//!   - Discord's bottom-left icons, voice channel icons, hotkeys, and Gateway
//!     `VOICE_STATE_UPDATE` packets all stay 100% native and synced with what others see.
//!   - Hooks `Engine::sync_self_mute_deafen(&mut Engine)` directly inside
//!     `discord_media_core.dll` (`ctl.rs`, the exact single master function that sets
//!     capture input mute, render output deafen, and per-participant mute).
//!   - When **Fake Mute** is armed: unmuted works normally; muting in Discord shows the
//!     red mute icon everywhere while keeping your local microphone 100% live (`self_mute = 0`).
//!   - When **Fake Deafen** is armed: deafening in Discord shows the red deafen icon
//!     everywhere while keeping local playback live (`self_deafen = 0`, and mic live too
//!     when Keep Mic Live on Fake Deafen is enabled).
//!   - Toggling Fake Mute / Fake Deafen while already muted or deafened dispatches
//!     `Client::emit_voice_cmd(8, op, real_mute, real_deaf)` so `media_core`'s ctl thread
//!     re-applies the local audio state immediately live without touching UI icons.
//!
//! Zero leaks, zero hardcoded RVAs. Works across Official Discord Phoenix 2.0 (Stable & Canary)
//! and falls back cleanly on Legacy Beta 0.1.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::time::Duration;

use crate::config;
use crate::detour;
use crate::offsets::PeView;

type FnVoiceStateSerialize =
    unsafe extern "C" fn(out: *mut u8, vsu: *mut u8, serializer: *mut u8) -> *mut u8;

/// `Client::send_voice_state_update(client: &Client)` — broadcasts Gateway op 4 (for Fake Camera / Beta).
type FnSendVoiceStateUpdate = unsafe extern "C" fn(client: *const usize);

/// `Client::emit_voice_cmd(client: &Client, cmd: *const u8, flags: usize)` — sends a voice
/// command safely to `discord_media_core.dll`'s ctl thread (e.g. `cmd = (8, op=0x22, mute, deaf)`).
type FnEmitVoiceCmd = unsafe extern "C" fn(client: *const usize, cmd: *const u8, flags: usize);

/// `Engine::sync_self_mute_deafen(engine: *mut u8)` inside `discord_media_core.dll`.
type FnEngineSyncMuteDeaf = unsafe extern "C" fn(engine: *mut u8);

static ORIG_VSU_SERIALIZE: AtomicUsize = AtomicUsize::new(0);
static ORIG_ENGINE_SYNC_MUTE_DEAF: AtomicUsize = AtomicUsize::new(0);
static FN_SEND_VSU: AtomicUsize = AtomicUsize::new(0);
static FN_EMIT_VOICE_CMD: AtomicUsize = AtomicUsize::new(0);
static VOICE_MUTE_CMD_OP: AtomicU32 = AtomicU32::new(0x22);

static ENGINE_SELF_MUTE_OFF: AtomicU32 = AtomicU32::new(0x1926);
static ENGINE_SELF_DEAF_OFF: AtomicU32 = AtomicU32::new(0x1927);
static CLIENT_STATE_OFF_A: AtomicU32 = AtomicU32::new(0);
static CLIENT_STATE_OFF_B: AtomicU32 = AtomicU32::new(0);
static LAST_REAL_MUTE: AtomicU8 = AtomicU8::new(0);
static LAST_REAL_DEAF: AtomicU8 = AtomicU8::new(0);
static LAST_EFF_MUTE: AtomicU8 = AtomicU8::new(0xFF);
static LAST_EFF_DEAF: AtomicU8 = AtomicU8::new(0xFF);

static CHAN_OFF: AtomicU32 = AtomicU32::new(0x10);
static MUTE_OFF: AtomicU32 = AtomicU32::new(0x58);
static DEAF_OFF: AtomicU32 = AtomicU32::new(0x59);
static VIDEO_OFF: AtomicU32 = AtomicU32::new(0x5A);

static HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static HOOKS_TOTAL: AtomicU32 = AtomicU32::new(1);
static SPOOFED_PACKETS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug)]
pub struct FakeMuteDeafenStats {
    pub hooks_active: u32,
    pub hooks_total: u32,
    pub spoofed_packets: u64,
    pub can_live_broadcast: bool,
    pub native_sync_ready: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedFakeMuteDeafen {
    pub vsu_serialize_rva: Option<u32>,
    pub send_vsu_rva: Option<u32>,
    pub emit_voice_cmd_rva: Option<u32>,
    pub voice_mute_cmd_op: u32,
    pub client_state_off_a: u32,
    pub client_state_off_b: u32,
    pub chan_off: u32,
    pub mute_off: u32,
    pub deaf_off: u32,
    pub video_off: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedMediaCoreMuteDeaf {
    pub engine_sync_rva: Option<u32>,
    pub self_mute_off: u32,
    pub self_deaf_off: u32,
}

pub fn stats_snapshot() -> FakeMuteDeafenStats {
    FakeMuteDeafenStats {
        hooks_active: HOOKS_ACTIVE.load(Ordering::Relaxed),
        hooks_total: HOOKS_TOTAL.load(Ordering::Relaxed),
        spoofed_packets: SPOOFED_PACKETS.load(Ordering::Relaxed),
        can_live_broadcast: (FN_EMIT_VOICE_CMD.load(Ordering::Acquire) != 0
            || FN_SEND_VSU.load(Ordering::Acquire) != 0)
            && crate::plugins::follow_user::client_arc_inner() != 0,
        native_sync_ready: ORIG_ENGINE_SYNC_MUTE_DEAF.load(Ordering::Acquire) != 0,
    }
}

/// Thread-safely asks `discord_media_core.dll`'s ctl thread to re-run
/// `Engine::sync_self_mute_deafen` with Discord's current real mute/deaf state,
/// applying Fake Mute / Fake Deafen toggles **live** without touching UI icons or rejoining.
pub fn reapply_local_audio() -> bool {
    let emit_va = FN_EMIT_VOICE_CMD.load(Ordering::Acquire);
    let send_va = FN_SEND_VSU.load(Ordering::Acquire);
    let engine_hooked = ORIG_ENGINE_SYNC_MUTE_DEAF.load(Ordering::Acquire) != 0;
    let arc_inner = crate::plugins::follow_user::client_arc_inner();
    if arc_inner == 0 {
        return false;
    }
    let off_a = CLIENT_STATE_OFF_A.load(Ordering::Acquire) as usize;
    let off_b = CLIENT_STATE_OFF_B.load(Ordering::Acquire) as usize;
    if emit_va != 0 && engine_hooked && off_a != 0 && off_b != 0 {
        let op = VOICE_MUTE_CMD_OP.load(Ordering::Relaxed) as u64;
        std::thread::spawn(move || {
            let arc_now = crate::plugins::follow_user::client_arc_inner();
            if arc_now == 0 {
                return;
            }
            let client_handle: usize = arc_now;
            let base_ptr = arc_now as *const u8;
            // Re-emit Discord's own unchanged voice state bytes `(off_a, off_b ^ 1)`
            // — identical to `toggle_mute` step3 without mutating any field on `Client`
            // or changing any UI icon.
            let mut cmd = [0u8; 64];
            cmd[0] = 8;
            cmd[8..16].copy_from_slice(&op.to_le_bytes());
            unsafe {
                let b_a = *base_ptr.add(off_a);
                let b_b = *base_ptr.add(off_b);
                cmd[16] = b_a;
                cmd[17] = b_b ^ 1;
                let f: FnEmitVoiceCmd = std::mem::transmute(emit_va);
                f(&client_handle as *const usize, cmd.as_ptr(), 0);
                if send_va != 0 {
                    let s: FnSendVoiceStateUpdate = std::mem::transmute(send_va);
                    s(&client_handle as *const usize);
                }
            }
        });
        return true;
    }
    broadcast_voice_state()
}

/// Immediately triggers `Client::send_voice_state_update(&Client)` on a background thread
/// (used for Fake Camera and Beta fallback).
pub fn broadcast_voice_state() -> bool {
    let send_va = FN_SEND_VSU.load(Ordering::Acquire);
    let arc_inner = crate::plugins::follow_user::client_arc_inner();
    if send_va == 0 || arc_inner == 0 {
        return false;
    }
    std::thread::spawn(move || {
        let arc_now = crate::plugins::follow_user::client_arc_inner();
        if arc_now == 0 {
            return;
        }
        let client_handle: usize = arc_now;
        unsafe {
            let f: FnSendVoiceStateUpdate = std::mem::transmute(send_va);
            f(&client_handle as *const usize);
        }
    });
    true
}

pub fn toggle_fake_mute() -> bool {
    let next = config::update(|c| c.fake_voice_mute = !c.fake_voice_mute);
    let applied = reapply_local_audio();
    crate::log_line(&format!(
        "[fake_mute_deafen] Fake Mute -> {} (live_sync={applied}, discord_muted={})",
        if next.fake_voice_mute { "ON" } else { "OFF" },
        LAST_REAL_MUTE.load(Ordering::Relaxed) != 0
    ));
    next.fake_voice_mute
}

pub fn toggle_fake_deafen() -> bool {
    let next = config::update(|c| c.fake_voice_deafen = !c.fake_voice_deafen);
    let applied = reapply_local_audio();
    crate::log_line(&format!(
        "[fake_mute_deafen] Fake Deafen -> {} (live_sync={applied}, discord_deafened={})",
        if next.fake_voice_deafen { "ON" } else { "OFF" },
        LAST_REAL_DEAF.load(Ordering::Relaxed) != 0
    ));
    next.fake_voice_deafen
}

pub fn toggle_auto_mute() -> bool {
    let next = config::update(|c| c.fake_voice_auto_mute = !c.fake_voice_auto_mute);
    let applied = reapply_local_audio();
    crate::log_line(&format!(
        "[fake_mute_deafen] Keep Mic Live on Fake Deafen -> {} (live_sync={applied})",
        if next.fake_voice_auto_mute { "ON" } else { "OFF" }
    ));
    next.fake_voice_auto_mute
}

pub fn toggle_fake_camera() -> bool {
    let next = config::update(|c| c.fake_voice_video = !c.fake_voice_video);
    let sent = broadcast_voice_state();
    crate::log_line(&format!(
        "[fake_mute_deafen] Fake Camera -> {} (live_broadcast={sent})",
        if next.fake_voice_video { "ON" } else { "OFF" }
    ));
    next.fake_voice_video
}

/// Intercepts `Engine::sync_self_mute_deafen(&mut Engine)` inside `discord_media_core.dll`.
/// Discord's UI buttons, VC icons, and Gateway state stay 100% natively synced while
/// local capture mute, RTP voice connection mute, VAD/speaking, and render/participant
/// deafen all follow `eff_mute` / `eff_deaf` when Fake Mute / Fake Deafen is armed.
///
/// Crucially, we keep `eff_mute` and `eff_deaf` written in `Engine` after `orig(engine)`
/// returns (do NOT restore `real_mute`/`real_deaf`), because `discord_media_core.dll`
/// immediately reads `[engine + self_mute_off]` / `[engine + self_deaf_off]` in
/// `Engine::sync_voice_conn_mute` (5 instructions later), in the periodic speaking/VAD
/// loop, on reconnect, and whenever new participants join the channel.
unsafe extern "C" fn detour_engine_sync_mute_deaf(engine: *mut u8) {
    let orig: FnEngineSyncMuteDeaf =
        std::mem::transmute(ORIG_ENGINE_SYNC_MUTE_DEAF.load(Ordering::Acquire));
    if engine.is_null() {
        return orig(engine);
    }

    let mute_off = ENGINE_SELF_MUTE_OFF.load(Ordering::Relaxed) as usize;
    let deaf_off = ENGINE_SELF_DEAF_OFF.load(Ordering::Relaxed) as usize;
    let in_m = *engine.add(mute_off);
    let in_d = *engine.add(deaf_off);

    let prev_eff_m = LAST_EFF_MUTE.load(Ordering::Acquire);
    let prev_eff_d = LAST_EFF_DEAF.load(Ordering::Acquire);
    let prev_real_m = LAST_REAL_MUTE.load(Ordering::Acquire);
    let prev_real_d = LAST_REAL_DEAF.load(Ordering::Acquire);

    // If `discord_media_core.dll` wrote a value different from our last effective value
    // (or this is the first call), it definitely received a fresh `Some(val)` from Discord.
    // Otherwise keep `LAST_REAL_*` (which `VoiceStateUpdate::serialize` also keeps synced).
    let real_mute = if prev_eff_m == 0xFF || in_m != prev_eff_m {
        in_m
    } else {
        prev_real_m
    };
    let real_deaf = if prev_eff_d == 0xFF || in_d != prev_eff_d {
        in_d
    } else {
        prev_real_d
    };
    LAST_REAL_MUTE.store(real_mute, Ordering::Release);
    LAST_REAL_DEAF.store(real_deaf, Ordering::Release);

    let cfg = config::get();
    let mut eff_mute = real_mute;
    let mut eff_deaf = real_deaf;
    if cfg.fake_voice_enabled && !crate::is_critical_update_locked() {
        if cfg.fake_voice_mute && eff_mute != 0 {
            eff_mute = 0;
        }
        if cfg.fake_voice_deafen && eff_deaf != 0 {
            eff_deaf = 0;
            if cfg.fake_voice_auto_mute {
                eff_mute = 0;
            }
        }
    }

    if eff_mute != real_mute || eff_deaf != real_deaf {
        SPOOFED_PACKETS.fetch_add(1, Ordering::Relaxed);
    }
    if prev_real_m != real_mute
        || prev_real_d != real_deaf
        || prev_eff_m != eff_mute
        || prev_eff_d != eff_deaf
    {
        crate::log_line(&format!(
            "[fake_mute_deafen] Audio engine sync: discord=(m={real_mute},d={real_deaf}) -> local=(m={eff_mute},d={eff_deaf})"
        ));
    }

    *engine.add(mute_off) = eff_mute;
    *engine.add(deaf_off) = eff_deaf;
    LAST_EFF_MUTE.store(eff_mute, Ordering::Release);
    LAST_EFF_DEAF.store(eff_deaf, Ordering::Release);

    orig(engine);
}

unsafe extern "C" fn detour_vsu_serialize(
    out: *mut u8,
    vsu: *mut u8,
    serializer: *mut u8,
) -> *mut u8 {
    let orig: FnVoiceStateSerialize =
        std::mem::transmute(ORIG_VSU_SERIALIZE.load(Ordering::Acquire));

    if !vsu.is_null() {
        let chan_tag = *(vsu.add(CHAN_OFF.load(Ordering::Relaxed) as usize) as *const u32);
        if chan_tag == 1 {
            let m_ptr = vsu.add(MUTE_OFF.load(Ordering::Relaxed) as usize);
            let d_ptr = vsu.add(DEAF_OFF.load(Ordering::Relaxed) as usize);
            let v_ptr = vsu.add(VIDEO_OFF.load(Ordering::Relaxed) as usize);

            let orig_m = *m_ptr;
            let orig_d = *d_ptr;
            let orig_v = *v_ptr;

            // Always mirror Discord's ground-truth native mute/deaf state when in VC.
            LAST_REAL_MUTE.store(orig_m, Ordering::Release);
            LAST_REAL_DEAF.store(orig_d, Ordering::Release);

            let cfg = config::get();
            if cfg.fake_voice_enabled && !crate::is_critical_update_locked() {
                // On Phoenix 2.0 (`Engine::sync_self_mute_deafen` hooked in `discord_media_core.dll`),
                // mute/deafen stay 100% natively synced with Discord's buttons & icons;
                // `VoiceStateUpdate::serialize` only handles Fake Camera (plus Beta fallback).
                let use_legacy_vsu = ORIG_ENGINE_SYNC_MUTE_DEAF.load(Ordering::Acquire) == 0;
                let want_mute = use_legacy_vsu
                    && (cfg.fake_voice_mute || (cfg.fake_voice_deafen && cfg.fake_voice_auto_mute));
                let want_deaf = use_legacy_vsu && cfg.fake_voice_deafen;
                let want_video = cfg.fake_voice_video;

                if want_mute || want_deaf || want_video {
                    if want_mute {
                        *m_ptr = 1;
                    }
                    if want_deaf {
                        *d_ptr = 1;
                    }
                    if want_video {
                        *v_ptr = 1;
                    }
                    SPOOFED_PACKETS.fetch_add(1, Ordering::Relaxed);

                    let res = orig(out, vsu, serializer);

                    *m_ptr = orig_m;
                    *d_ptr = orig_d;
                    *v_ptr = orig_v;
                    return res;
                }
            }
        }
    }

    orig(out, vsu, serializer)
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
                if off <= 0x200 {
                    return Some(off);
                }
            }
        }
    }
    None
}

fn direct_callees(pe: &PeView, fb: u32, fe: u32) -> Vec<(u32, u32)> {
    let Some(body) = pe.text_slice(fb, (fe - fb) as usize) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 5 <= body.len() {
        if body[i] == 0xE8 {
            let disp = i32::from_le_bytes([body[i + 1], body[i + 2], body[i + 3], body[i + 4]]);
            let tgt = fb
                .wrapping_add(i as u32)
                .wrapping_add(5)
                .wrapping_add(disp as u32);
            if let Some(bounds) = pe.enclosing_function(tgt) {
                if bounds.0 == tgt && !out.contains(&bounds) {
                    out.push(bounds);
                }
            }
        }
        i += 1;
    }
    out
}

/// Extracts `(emit_voice_cmd_rva, cmd_op, client_state_off_a, client_state_off_b)` from
/// `toggle_mute` step3 (`0xb8084f0`), where Discord loads `[client + off_a]` / `[client + off_b]`,
/// builds `cmd = (8, op=0x22, b_a, b_b ^ 1)`, and calls `Client::emit_voice_cmd`:
///   `44 0F B6 BB <off_a:u32> 44 0F B6 AB <off_b:u32> ... C6 45 <d0> 08 48 C7 45 <d1> <op:u32> ... 45 31 C0 E8 <emit>`
fn extract_emit_voice_cmd(pe: &PeView, s3b: u32, s3e: u32) -> Option<(u32, u32, u32, u32)> {
    let body = pe.text_slice(s3b, (s3e - s3b) as usize)?;
    let mut i = 0usize;
    while i + 36 <= body.len() {
        if body[i] == 0xC6
            && body[i + 1] == 0x45
            && body[i + 3] == 0x08
            && body[i + 4] == 0x48
            && body[i + 5] == 0xC7
            && body[i + 6] == 0x45
        {
            let op = u32::from_le_bytes([body[i + 8], body[i + 9], body[i + 10], body[i + 11]]);
            if (0x10..=0x60).contains(&op) {
                // Find preceding pair of `movzx r*, byte [reg + disp32]` (`0F B6 <modrm> <disp32>`)
                // loading consecutive Client voice state bytes `(off_a, off_a + 1)`.
                let mut off_a = 0u32;
                let mut off_b = 0u32;
                let back_lo = i.saturating_sub(64);
                let mut prev_disp = 0u32;
                let mut k = back_lo;
                while k + 7 <= i {
                    if body[k] == 0x0F && body[k + 1] == 0xB6 && (body[k + 2] & 0xC0) == 0x80 {
                        let d = u32::from_le_bytes([
                            body[k + 3],
                            body[k + 4],
                            body[k + 5],
                            body[k + 6],
                        ]);
                        if d > 0x1000 && d < 0x40000 {
                            if prev_disp != 0 && d == prev_disp + 1 {
                                off_a = prev_disp;
                                off_b = d;
                            }
                            prev_disp = d;
                        }
                        k += 7;
                    } else {
                        k += 1;
                    }
                }
                // Find `45 31 C0 E8 <rel32>` within the next 28 bytes
                let hi = (i + 32).min(body.len().saturating_sub(8));
                for j in (i + 12)..hi {
                    if body[j] == 0x45
                        && body[j + 1] == 0x31
                        && body[j + 2] == 0xC0
                        && body[j + 3] == 0xE8
                    {
                        let disp = i32::from_le_bytes([
                            body[j + 4],
                            body[j + 5],
                            body[j + 6],
                            body[j + 7],
                        ]);
                        let tgt = s3b
                            .wrapping_add((j + 3) as u32)
                            .wrapping_add(5)
                            .wrapping_add(disp as u32);
                        if let Some((efb, efe)) = pe.enclosing_function(tgt) {
                            if efb == tgt && (1000..6000).contains(&(efe - efb)) {
                                return Some((efb, op, off_a, off_b));
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// Resolves `Engine::sync_self_mute_deafen(&mut Engine)` and its `(self_mute_off, self_deaf_off)`
/// struct offsets inside `discord_media_core.dll` via the `ctl.rs` `mutedself_muteself_deafen`
/// tracing callsite (zero hardcoded RVAs).
pub fn verify_media_core_signatures(media_pe: &PeView) -> ResolvedMediaCoreMuteDeaf {
    let mut self_mute_off = 0x1926u32;
    let mut self_deaf_off = 0x1927u32;

    let Some(p) = find_subslice(media_pe.rdata, b"mutedself_muteself_deafen") else {
        return ResolvedMediaCoreMuteDeaf {
            engine_sync_rva: None,
            self_mute_off,
            self_deaf_off,
        };
    };

    // Walk back to `"event "` start of the `ctl.rs:<line>` tracing event name
    let back_lo = p.saturating_sub(180);
    let Some(ev_rel) = find_subslice(&media_pe.rdata[back_lo..p], b"event ") else {
        return ResolvedMediaCoreMuteDeaf {
            engine_sync_rva: None,
            self_mute_off,
            self_deaf_off,
        };
    };
    let ev_va = media_pe.image_base + (media_pe.rdata_rva + (back_lo + ev_rel) as u32) as u64;
    let ev_bytes = ev_va.to_le_bytes();
    let Some(meta_off) = find_subslice(media_pe.rdata, &ev_bytes) else {
        return ResolvedMediaCoreMuteDeaf {
            engine_sync_rva: None,
            self_mute_off,
            self_deaf_off,
        };
    };
    if meta_off + 0x38 > media_pe.rdata.len() {
        return ResolvedMediaCoreMuteDeaf {
            engine_sync_rva: None,
            self_mute_off,
            self_deaf_off,
        };
    }

    // `Metadata + 0x30` stores the `.data` DefaultCallsite pointer referenced by `sync_self_mute_deafen`
    let callsite_va =
        u64::from_le_bytes(media_pe.rdata[meta_off + 0x30..meta_off + 0x38].try_into().unwrap());
    if callsite_va < media_pe.image_base {
        return ResolvedMediaCoreMuteDeaf {
            engine_sync_rva: None,
            self_mute_off,
            self_deaf_off,
        };
    }
    let callsite_rva = (callsite_va - media_pe.image_base) as u32;

    // Scan `media_pe.text` for RIP-relative `48/4C 8B/8D ModRM` referencing `callsite_rva`
    let text = media_pe.text;
    let end = text.len().saturating_sub(7);
    let mut fn_bounds: Option<(u32, u32)> = None;
    let mut i = 0usize;
    while i < end {
        let b = text[i];
        if (b == 0x48 || b == 0x4C)
            && (text[i + 1] == 0x8B || text[i + 1] == 0x8D)
            && (text[i + 2] & 0xC7) == 5
        {
            let disp = i32::from_le_bytes([text[i + 3], text[i + 4], text[i + 5], text[i + 6]]);
            let tgt = media_pe
                .text_rva
                .wrapping_add(i as u32)
                .wrapping_add(7)
                .wrapping_add(disp as u32);
            if tgt == callsite_rva {
                if let Some((fb, fe)) = media_pe.enclosing_function(media_pe.text_rva + i as u32) {
                    if (300..2000).contains(&(fe - fb)) {
                        fn_bounds = Some((fb, fe));
                        break;
                    }
                }
            }
            i += 7;
        } else {
            i += 1;
        }
    }

    let Some((fb, _fe)) = fn_bounds else {
        return ResolvedMediaCoreMuteDeaf {
            engine_sync_rva: None,
            self_mute_off,
            self_deaf_off,
        };
    };

    // Extract exact `(self_mute_off, self_deaf_off)` from prologue:
    //   `80 B9 <mute_off:u32> 00 0F B6 81 <deaf_off:u32>`
    if let Some(head) = media_pe.text_slice(fb, 64) {
        for w in head.windows(14) {
            if w[0] == 0x80
                && w[1] == 0xB9
                && w[6] == 0x00
                && w[7] == 0x0F
                && w[8] == 0xB6
                && w[9] == 0x81
            {
                let mo = u32::from_le_bytes([w[2], w[3], w[4], w[5]]);
                let d_o = u32::from_le_bytes([w[10], w[11], w[12], w[13]]);
                if mo > 0x100 && mo < 0x10000 && d_o == mo + 1 {
                    self_mute_off = mo;
                    self_deaf_off = d_o;
                    break;
                }
            }
        }
    }

    ResolvedMediaCoreMuteDeaf {
        engine_sync_rva: Some(fb),
        self_mute_off,
        self_deaf_off,
    }
}

/// Resolves `(send_voice_state_update, emit_voice_cmd, voice_mute_cmd_op, off_a, off_b)` via the
/// `mute_toggles::toggle_mute` async task chain (zero hardcoded RVAs).
fn resolve_voice_mute_helpers(pe: &PeView) -> (Option<u32>, Option<u32>, u32, u32, u32) {
    let Some(idx) = find_subslice(pe.rdata, b"mute_toggles::toggle_mute::{{closure}}") else {
        return (None, None, 0x22, 0, 0);
    };
    let back_lo = idx.saturating_sub(140);
    let prefix = b"discord_desktop_voice::voice::mute_toggles::voice_op<";
    let Some(rel) = find_subslice(&pe.rdata[back_lo..idx], prefix) else {
        return (None, None, 0x22, 0, 0);
    };
    let str_rva = pe.rdata_rva + (back_lo + rel) as u32;

    let text = pe.text;
    let end = text.len().saturating_sub(7);
    let mut poll_fn_rva: Option<u32> = None;
    let mut i = 0usize;
    while i < end {
        let b = text[i];
        if (b == 0x48 || b == 0x4C) && text[i + 1] == 0x8D && (text[i + 2] & 0xC7) == 5 {
            let disp = i32::from_le_bytes([text[i + 3], text[i + 4], text[i + 5], text[i + 6]]);
            let tgt = pe
                .text_rva
                .wrapping_add(i as u32)
                .wrapping_add(7)
                .wrapping_add(disp as u32);
            if tgt == str_rva {
                if let Some((fb, fe)) = pe.enclosing_function(pe.text_rva + i as u32) {
                    if (80..260).contains(&(fe - fb)) {
                        if let Some(body) = pe.text_slice(fb, (fe - fb) as usize) {
                            let mut k = 0usize;
                            while k + 7 <= body.len() {
                                if (body[k] == 0x48 || body[k] == 0x4C)
                                    && body[k + 1] == 0x8D
                                    && (body[k + 2] & 0xC7) == 5
                                {
                                    let d2 = i32::from_le_bytes([
                                        body[k + 3],
                                        body[k + 4],
                                        body[k + 5],
                                        body[k + 6],
                                    ]);
                                    let vt_rva = fb
                                        .wrapping_add(k as u32)
                                        .wrapping_add(7)
                                        .wrapping_add(d2 as u32);
                                    if vt_rva != str_rva
                                        && vt_rva >= pe.rdata_rva
                                        && (vt_rva - pe.rdata_rva) as usize + 0x20 <= pe.rdata.len()
                                    {
                                        let voff = (vt_rva - pe.rdata_rva) as usize;
                                        let poll_va = u64::from_le_bytes(
                                            pe.rdata[voff + 0x18..voff + 0x20].try_into().unwrap(),
                                        );
                                        let text_lo = pe.image_base + pe.text_rva as u64;
                                        let text_hi = text_lo + pe.text.len() as u64;
                                        if poll_va >= text_lo && poll_va < text_hi {
                                            poll_fn_rva = Some((poll_va - pe.image_base) as u32);
                                            break;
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
                if poll_fn_rva.is_some() {
                    break;
                }
            }
            i += 7;
        } else {
            i += 1;
        }
    }

    let Some((pfb, pfe)) = poll_fn_rva.and_then(|r| pe.enclosing_function(r)) else {
        return (None, None, 0x22, 0, 0);
    };

    let is_send_vsu = |fb: u32, fe: u32| -> bool {
        if !(250..700).contains(&(fe - fb)) {
            return false;
        }
        let Some(head) = pe.text_slice(fb, (fe - fb).min(160) as usize) else {
            return false;
        };
        find_subslice(head, &[0x48, 0x8B, 0x01, 0x48, 0x8B, 0x90]).is_some()
            && find_subslice(head, &[0xF0, 0x48, 0x0F, 0xC1]).is_some()
    };

    let mut send_vsu = None;
    let mut emit_cmd = None;
    let mut cmd_op = 0x22u32;
    let mut off_a = 0u32;
    let mut off_b = 0u32;

    for (s1b, s1e) in direct_callees(pe, pfb, pfe) {
        if !(140..380).contains(&(s1e - s1b)) {
            continue;
        }
        for (s2b, s2e) in direct_callees(pe, s1b, s1e) {
            if !(350..1000).contains(&(s2e - s2b)) {
                continue;
            }
            for (s3b, s3e) in direct_callees(pe, s2b, s2e) {
                if !(600..2000).contains(&(s3e - s3b)) {
                    continue;
                }
                if emit_cmd.is_none() {
                    if let Some((ec, op, oa, ob)) = extract_emit_voice_cmd(pe, s3b, s3e) {
                        emit_cmd = Some(ec);
                        cmd_op = op;
                        off_a = oa;
                        off_b = ob;
                    }
                }
                for (s4b, s4e) in direct_callees(pe, s3b, s3e) {
                    if send_vsu.is_none() && is_send_vsu(s4b, s4e) {
                        send_vsu = Some(s4b);
                    }
                }
                if send_vsu.is_some() && emit_cmd.is_some() {
                    return (send_vsu, emit_cmd, cmd_op, off_a, off_b);
                }
            }
        }
    }
    (send_vsu, emit_cmd, cmd_op, off_a, off_b)
}

pub fn verify_signatures(pe: &PeView) -> ResolvedFakeMuteDeafen {
    let (send_vsu_rva, emit_voice_cmd_rva, voice_mute_cmd_op, client_state_off_a, client_state_off_b) =
        resolve_voice_mute_helpers(pe);
    const ANCHOR: &[u8] = b"VoiceStateUpdateguild_idchannel_idself_muteself_deafself_video";
    const FALLBACK_ANCHOR: &[u8] = b"self_muteself_deafself_video";
    let (base_rva, chan_str_rva, mute_str_rva, deaf_str_rva, video_str_rva) =
        if let Some(off) = find_subslice(pe.rdata, ANCHOR) {
            let b = pe.rdata_rva + off as u32;
            (b, b + 24, b + 34, b + 43, b + 52)
        } else if let Some(off) = find_subslice(pe.rdata, FALLBACK_ANCHOR) {
            let b = pe.rdata_rva + off as u32;
            // Canary 2.0 101605+: "guild_id"/"channel_id" merged elsewhere in .rdata;
            // anchor directly on "self_muteself_deafself_video".
            (b, 0, b, b + 9, b + 18)
        } else {
            return ResolvedFakeMuteDeafen {
                vsu_serialize_rva: None,
                send_vsu_rva,
                emit_voice_cmd_rva,
                voice_mute_cmd_op,
                client_state_off_a,
                client_state_off_b,
                chan_off: 0x10,
                mute_off: 0x58,
                deaf_off: 0x59,
                video_off: 0x5A,
            };
        };

    let text = pe.text;
    let end = text.len().saturating_sub(7);
    let mut fn_bounds: Option<(u32, u32)> = None;
    let mut i = 0usize;
    while i < end {
        let b = text[i];
        if (b == 0x48 || b == 0x4C) && text[i + 1] == 0x8D && (text[i + 2] & 0xC7) == 5 {
            let disp = i32::from_le_bytes([text[i + 3], text[i + 4], text[i + 5], text[i + 6]]);
            let tgt = pe
                .text_rva
                .wrapping_add(i as u32)
                .wrapping_add(7)
                .wrapping_add(disp as u32);
            if tgt == base_rva {
                if let Some((fb, fe)) = pe.enclosing_function(pe.text_rva + i as u32) {
                    if (250..2500).contains(&(fe - fb)) {
                        fn_bounds = Some((fb, fe));
                        break;
                    }
                }
            }
            i += 7;
        } else {
            i += 1;
        }
    }

    let Some((fb, fe)) = fn_bounds else {
        return ResolvedFakeMuteDeafen {
            vsu_serialize_rva: None,
            send_vsu_rva,
            emit_voice_cmd_rva,
            voice_mute_cmd_op,
            client_state_off_a,
            client_state_off_b,
            chan_off: 0x10,
            mute_off: 0x58,
            deaf_off: 0x59,
            video_off: 0x5A,
        };
    };

    let mut chan_off = 0x10u32;
    let mut mute_off = 0x58u32;
    let mut deaf_off = 0x59u32;
    let mut video_off = 0x5Au32;

    if let Some(body) = pe.text_slice(fb, (fe - fb) as usize) {
        let mut k = 0usize;
        while k + 7 <= body.len() {
            let b = body[k];
            if (b == 0x48 || b == 0x4C) && body[k + 1] == 0x8D && (body[k + 2] & 0xC7) == 5 {
                let disp =
                    i32::from_le_bytes([body[k + 3], body[k + 4], body[k + 5], body[k + 6]]);
                let tgt = fb
                    .wrapping_add(k as u32)
                    .wrapping_add(7)
                    .wrapping_add(disp as u32);
                let win_lo = k.saturating_sub(24);
                if chan_str_rva != 0 && tgt == chan_str_rva {
                    if let Some(o) = extract_preceding_r9_offset(&body[win_lo..k]) {
                        chan_off = o;
                    }
                } else if tgt == mute_str_rva {
                    if let Some(o) = extract_preceding_r9_offset(&body[win_lo..k]) {
                        mute_off = o;
                    }
                } else if tgt == deaf_str_rva {
                    if let Some(o) = extract_preceding_r9_offset(&body[win_lo..k]) {
                        deaf_off = o;
                    }
                } else if tgt == video_str_rva {
                    if let Some(o) = extract_preceding_r9_offset(&body[win_lo..k]) {
                        video_off = o;
                    }
                }
                k += 7;
            } else {
                k += 1;
            }
        }
    }

    ResolvedFakeMuteDeafen {
        vsu_serialize_rva: Some(fb),
        send_vsu_rva,
        emit_voice_cmd_rva,
        voice_mute_cmd_op,
        client_state_off_a,
        client_state_off_b,
        chan_off,
        mute_off,
        deaf_off,
        video_off,
    }
}

fn try_hook_media_core_once() -> bool {
    if ORIG_ENGINE_SYNC_MUTE_DEAF.load(Ordering::Acquire) != 0 {
        return true;
    }
    const MEDIA_CORE_W: [u16; 23] = [
        b'd' as u16, b'i' as u16, b's' as u16, b'c' as u16, b'o' as u16, b'r' as u16, b'd' as u16,
        b'_' as u16, b'm' as u16, b'e' as u16, b'd' as u16, b'i' as u16, b'a' as u16, b'_' as u16,
        b'c' as u16, b'o' as u16, b'r' as u16, b'e' as u16, b'.' as u16, b'd' as u16, b'l' as u16,
        b'l' as u16, 0,
    ];
    let media_base = unsafe { GetModuleHandleW(MEDIA_CORE_W.as_ptr()) } as usize;
    if media_base == 0 {
        return false;
    }
    let Some(media_pe) = (unsafe { PeView::from_loaded_module(media_base) }) else {
        return false;
    };
    let mres = verify_media_core_signatures(&media_pe);
    let Some(rva) = mres.engine_sync_rva else {
        crate::log_line("[fake_mute_deafen] INFO: Engine::sync_self_mute_deafen not found in discord_media_core.dll");
        return true; // stop retrying
    };
    ENGINE_SELF_MUTE_OFF.store(mres.self_mute_off, Ordering::Release);
    ENGINE_SELF_DEAF_OFF.store(mres.self_deaf_off, Ordering::Release);
    let addr = media_base + rva as usize;
    match unsafe { detour::install_hook(addr, detour_engine_sync_mute_deaf as *const () as usize) }
    {
        Ok(h) => {
            ORIG_ENGINE_SYNC_MUTE_DEAF.store(h.trampoline, Ordering::Release);
            HOOKS_ACTIVE.fetch_add(1, Ordering::Relaxed);
            crate::log_line(&format!(
                "[fake_mute_deafen] Hooked Engine::sync_self_mute_deafen in discord_media_core.dll @ 0x{addr:x} (rva=0x{rva:x}, m=+0x{:x}, d=+0x{:x}, stolen={}B) [native UI-synced mode]",
                mres.self_mute_off, mres.self_deaf_off, h.stolen_len
            ));
        }
        Err(e) => crate::log_line(&format!(
            "[fake_mute_deafen] ERROR hooking Engine::sync_self_mute_deafen: {e}"
        )),
    }
    true
}

pub fn init(base: usize, pe: &PeView) {
    let res = verify_signatures(pe);
    CHAN_OFF.store(res.chan_off, Ordering::Release);
    MUTE_OFF.store(res.mute_off, Ordering::Release);
    DEAF_OFF.store(res.deaf_off, Ordering::Release);
    VIDEO_OFF.store(res.video_off, Ordering::Release);
    VOICE_MUTE_CMD_OP.store(res.voice_mute_cmd_op, Ordering::Release);
    CLIENT_STATE_OFF_A.store(res.client_state_off_a, Ordering::Release);
    CLIENT_STATE_OFF_B.store(res.client_state_off_b, Ordering::Release);

    if let Some(rva) = res.send_vsu_rva {
        FN_SEND_VSU.store(base + rva as usize, Ordering::Release);
        crate::log_line(&format!(
            "[fake_mute_deafen] Resolved Client::send_voice_state_update @ 0x{:x} (rva=0x{rva:x})",
            base + rva as usize
        ));
    }
    if let Some(rva) = res.emit_voice_cmd_rva {
        FN_EMIT_VOICE_CMD.store(base + rva as usize, Ordering::Release);
        crate::log_line(&format!(
            "[fake_mute_deafen] Resolved Client::emit_voice_cmd          @ 0x{:x} (rva=0x{rva:x}, op=0x{:x}, state=+0x{:x}/+0x{:x})",
            base + rva as usize, res.voice_mute_cmd_op, res.client_state_off_a, res.client_state_off_b
        ));
    }

    let mut active = 0u32;
    let total = if res.emit_voice_cmd_rva.is_some() { 2 } else { 1 };
    HOOKS_TOTAL.store(total, Ordering::Release);

    if let Some(rva) = res.vsu_serialize_rva {
        let addr = base + rva as usize;
        match unsafe { detour::install_hook(addr, detour_vsu_serialize as *const () as usize) } {
            Ok(h) => {
                ORIG_VSU_SERIALIZE.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[fake_mute_deafen] Hooked VoiceStateUpdate::serialize       @ 0x{addr:x} (rva=0x{rva:x}, ch=+0x{:x} m=+0x{:x} d=+0x{:x} v=+0x{:x}, stolen={}B)",
                    res.chan_off, res.mute_off, res.deaf_off, res.video_off, h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[fake_mute_deafen] ERROR hooking VoiceStateUpdate::serialize: {e}"
            )),
        }
    } else {
        crate::log_line("[fake_mute_deafen] WARN: failed to resolve VoiceStateUpdate::serialize");
    }

    HOOKS_ACTIVE.store(active, Ordering::Release);

    // Hook `Engine::sync_self_mute_deafen` in `discord_media_core.dll` immediately if loaded,
    // or attach as soon as Discord loads `discord_media_core.dll`.
    if !try_hook_media_core_once() && res.emit_voice_cmd_rva.is_some() {
        std::thread::spawn(|| {
            while !crate::is_shutdown_requested() {
                if try_hook_media_core_once() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_vsu_field_offsets() {
        let m = [0x4C, 0x8D, 0x4F, 0x58, 0xC6, 0x45, 0x67, 0x01];
        let d = [0x4C, 0x8D, 0x4F, 0x59, 0xC6, 0x45, 0x67, 0x01];
        let v = [0x4C, 0x8D, 0x4F, 0x5A, 0xC6, 0x45, 0x67, 0x01];
        assert_eq!(extract_preceding_r9_offset(&m), Some(0x58));
        assert_eq!(extract_preceding_r9_offset(&d), Some(0x59));
        assert_eq!(extract_preceding_r9_offset(&v), Some(0x5A));
    }
}
