//! Native Discord Phoenix GPUI Context & Popover Menu Injection
//!
//! Injects 100% native Discord `MenuItem::Checkbox` items directly into:
//!   1. **Audio Device Popover (`AudioDeviceMenu::build_items`)**:
//!      - Mic `^` popover: `Fake Mute` checkbox right above the bottom separator & `Voice Settings`.
//!      - Headphones `^` popover: `Fake Deafen` & `Auto-Mute` checkboxes right above `Voice Settings`.
//!   2. **User Right-Click Context Menu (`UserContextMenu::voice_items`)**:
//!      - `Follow User` checkbox right below `Mute` / `Mute Soundboard` / `Disable Video`.
//!
//! Zero heap allocations, zero cross-allocator frees (`vtable.size == 0`, static ring pool),
//! zero hardcoded RVAs. Works across Official Discord Phoenix 2.0 (Stable & Canary) and
//! gracefully degrades if any menu signature is absent on Legacy Beta.

use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::config;
use crate::detour;
use crate::gpui::{self, SharedString};
use crate::offsets::PeView;
use crate::plugins::{fake_mute_deafen, follow_user, msglog};

/// Raw Rust `Vec<MenuItem>` header (`[cap, ptr, len]` on Phoenix's rustc layout).
#[repr(C)]
struct RustVec {
    cap: usize,
    ptr: *mut u8,
    len: usize,
}

type FnUserVoiceItems = unsafe extern "C" fn(
    out_vec: *mut RustVec,
    user_id: u64,
    client: *const u8,
    a4: usize,
    a5: usize,
    a6: usize,
    a7: usize,
    a8: usize,
) -> *mut RustVec;

type FnAudioDeviceBuildItems = unsafe extern "C" fn(
    out_vec: *mut RustVec,
    menu_kind: u8,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) -> *mut RustVec;

type FnMenuCheckboxPropsNew = unsafe extern "C" fn(
    out_props: *mut u8,
    label: *const SharedString,
    enabled: u8,
    checked: u8,
) -> *mut u8;

type FnVecMenuItemPush = unsafe extern "C" fn(vec: *mut RustVec, item: *mut u8);
type FnRawVecGrowOne = unsafe extern "C" fn(vec: *mut RustVec);

type FnGlobalClientGet = unsafe extern "C" fn(app: *const u8) -> *const u8;
type FnGlobalClientToArc = unsafe extern "C" fn(global: *const u8) -> *const u8;

static ORIG_USER_VOICE_ITEMS: AtomicUsize = AtomicUsize::new(0);
static ORIG_AUDIO_DEVICE_ITEMS: AtomicUsize = AtomicUsize::new(0);
static FN_CHECKBOX_PROPS_NEW: AtomicUsize = AtomicUsize::new(0);
static FN_VEC_MENU_PUSH: AtomicUsize = AtomicUsize::new(0);
static FN_VEC_MENU_GROW_ONE: AtomicUsize = AtomicUsize::new(0);
static FN_GLOBAL_CLIENT_GET: AtomicUsize = AtomicUsize::new(0);
static FN_GLOBAL_CLIENT_TO_ARC: AtomicUsize = AtomicUsize::new(0);

static MENU_ITEM_STRIDE: AtomicU32 = AtomicU32::new(0x210);
static CHECKBOX_PROPS_OFF: AtomicU32 = AtomicU32::new(0x20);
static CHECKBOX_PROPS_SIZE: AtomicU32 = AtomicU32::new(0x1E0);
static CHECKBOX_DISCRIMINANT: AtomicU32 = AtomicU32::new(2);

static HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static HOOKS_TOTAL: AtomicU32 = AtomicU32::new(2);
static LOGGED_AUDIO_KINDS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug)]
pub struct ResolvedNativeMenu {
    pub user_voice_items_rva: Option<u32>,
    pub audio_device_items_rva: Option<u32>,
    pub checkbox_props_new_rva: Option<u32>,
    pub vec_menu_push_rva: Option<u32>,
    pub vec_menu_grow_one_rva: Option<u32>,
    pub global_client_get_rva: Option<u32>,
    pub global_client_to_arc_rva: Option<u32>,
    pub item_stride: u32,
    pub props_off: u32,
    pub props_size: u32,
    pub checkbox_discriminant: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct NativeMenuStats {
    pub hooks_active: u32,
    pub hooks_total: u32,
    pub user_menu_ready: bool,
    pub audio_menu_ready: bool,
}

pub fn stats_snapshot() -> NativeMenuStats {
    NativeMenuStats {
        hooks_active: HOOKS_ACTIVE.load(Ordering::Relaxed),
        hooks_total: HOOKS_TOTAL.load(Ordering::Relaxed),
        user_menu_ready: ORIG_USER_VOICE_ITEMS.load(Ordering::Acquire) != 0,
        audio_menu_ready: ORIG_AUDIO_DEVICE_ITEMS.load(Ordering::Acquire) != 0,
    }
}

// ============================================================================
// Zero-Alloc Arc<dyn Fn> Callback Slots (matches Discord's exact ArcInner ABI)
// ============================================================================
//
// `MenuItem::Checkbox` stores an `Arc<dyn Fn(...)>` fat pointer at `+0x10` / `+0x18`:
//   - `[arc_ptr + 0x00]` = `strong: AtomicUsize` (Discord's `Arc::clone`/`drop` inc/dec this!)
//   - `[arc_ptr + 0x08]` = `weak: AtomicUsize`
//   - `[arc_ptr + 0x10]` = closure data (`kind: AtomicU64`, `arg: AtomicU64`) — THIS pointer
//     (`arc_ptr + 0x10`) is what Discord passes as `rcx` (`data`) to `vtable.call*`!
//
// Keeping `strong = weak = 0x1000_0000` ensures Discord's `Arc::drop` never hits 0 and never
// calls Discord's allocator on our static slots (zero cross-allocator free, zero leak).

const ACT_FAKE_MUTE: u64 = 1;
const ACT_FAKE_DEAFEN: u64 = 2;
const ACT_FAKE_AUTO_MUTE: u64 = 3;
const ACT_FOLLOW_USER: u64 = 4;
const ACT_FAKE_CAMERA: u64 = 5;

#[repr(C, align(8))]
struct MenuArcInner {
    strong: AtomicUsize, // +0x00
    weak: AtomicUsize,   // +0x08
    kind: AtomicU64,     // +0x10 (passed as `data` to `vtable.call`)
    arg: AtomicU64,      // +0x18
}

impl MenuArcInner {
    const fn with_action(kind: u64, arg: u64) -> Self {
        Self {
            strong: AtomicUsize::new(0x1000_0000),
            weak: AtomicUsize::new(0x1000_0000),
            kind: AtomicU64::new(kind),
            arg: AtomicU64::new(arg),
        }
    }
}

// Dedicated immutable static Arc slots for AudioDeviceMenu toggles (zero ring-buffer collisions!)
static SLOT_FAKE_MUTE: MenuArcInner = MenuArcInner::with_action(ACT_FAKE_MUTE, 0);
static SLOT_FAKE_DEAFEN: MenuArcInner = MenuArcInner::with_action(ACT_FAKE_DEAFEN, 0);
static SLOT_FAKE_AUTO_MUTE: MenuArcInner = MenuArcInner::with_action(ACT_FAKE_AUTO_MUTE, 0);
static SLOT_FAKE_CAMERA: MenuArcInner = MenuArcInner::with_action(ACT_FAKE_CAMERA, 0);

// 256-slot pool for per-user `Follow User` checkboxes
const FOLLOW_POOL_CAP: usize = 256;
static FOLLOW_ACTION_POOL: [MenuArcInner; FOLLOW_POOL_CAP] =
    [const { MenuArcInner::with_action(ACT_FOLLOW_USER, 0) }; FOLLOW_POOL_CAP];
static FOLLOW_POOL_CURSOR: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
struct ArcFnVtable {
    drop_in_place: unsafe extern "C" fn(*mut u8),
    size: usize,
    align: usize,
    call_once: unsafe extern "C" fn(*mut u8, usize, *mut u8, *mut u8),
    call_mut: unsafe extern "C" fn(*mut u8, usize, *mut u8, *mut u8),
    call: unsafe extern "C" fn(*const u8, usize, *mut u8, *mut u8),
}

unsafe extern "C" fn menu_cb_noop_drop(_: *mut u8) {}

unsafe extern "C" fn menu_cb_mut(data: *mut u8, arg2: usize, win: *mut u8, app: *mut u8) {
    menu_cb_call(data as *const u8, arg2, win, app);
}

/// `data` points directly to `&MenuArcInner.kind` (`arc_ptr + 0x10`).
unsafe extern "C" fn menu_cb_call(data: *const u8, _arg2: usize, _win: *mut u8, _app: *mut u8) {
    if data.is_null() {
        return;
    }
    let kind = (*(data as *const AtomicU64)).load(Ordering::Acquire);
    let arg = (*(data.add(8) as *const AtomicU64)).load(Ordering::Acquire);
    match kind {
        ACT_FAKE_MUTE => {
            fake_mute_deafen::toggle_fake_mute();
        }
        ACT_FAKE_DEAFEN => {
            fake_mute_deafen::toggle_fake_deafen();
        }
        ACT_FAKE_AUTO_MUTE => {
            fake_mute_deafen::toggle_auto_mute();
        }
        ACT_FOLLOW_USER => {
            follow_user::toggle_follow_user(arg);
        }
        ACT_FAKE_CAMERA => {
            fake_mute_deafen::toggle_fake_camera();
        }
        _ => {}
    }
}

static MENU_CB_VTABLE: ArcFnVtable = ArcFnVtable {
    drop_in_place: menu_cb_noop_drop,
    size: 16,
    align: 8,
    call_once: menu_cb_mut,
    call_mut: menu_cb_mut,
    call: menu_cb_call,
};

fn alloc_menu_action(kind: u64, arg: u64) -> *const MenuArcInner {
    match kind {
        ACT_FAKE_MUTE => {
            SLOT_FAKE_MUTE.strong.store(0x1000_0000, Ordering::Relaxed);
            SLOT_FAKE_MUTE.weak.store(0x1000_0000, Ordering::Relaxed);
            &SLOT_FAKE_MUTE
        }
        ACT_FAKE_DEAFEN => {
            SLOT_FAKE_DEAFEN.strong.store(0x1000_0000, Ordering::Relaxed);
            SLOT_FAKE_DEAFEN.weak.store(0x1000_0000, Ordering::Relaxed);
            &SLOT_FAKE_DEAFEN
        }
        ACT_FAKE_AUTO_MUTE => {
            SLOT_FAKE_AUTO_MUTE.strong.store(0x1000_0000, Ordering::Relaxed);
            SLOT_FAKE_AUTO_MUTE.weak.store(0x1000_0000, Ordering::Relaxed);
            &SLOT_FAKE_AUTO_MUTE
        }
        ACT_FAKE_CAMERA => {
            SLOT_FAKE_CAMERA.strong.store(0x1000_0000, Ordering::Relaxed);
            SLOT_FAKE_CAMERA.weak.store(0x1000_0000, Ordering::Relaxed);
            &SLOT_FAKE_CAMERA
        }
        _ => {
            let idx = FOLLOW_POOL_CURSOR.fetch_add(1, Ordering::Relaxed) % FOLLOW_POOL_CAP;
            let slot = &FOLLOW_ACTION_POOL[idx];
            slot.strong.store(0x1000_0000, Ordering::Relaxed);
            slot.weak.store(0x1000_0000, Ordering::Relaxed);
            slot.arg.store(arg, Ordering::Relaxed);
            slot.kind.store(kind, Ordering::Release);
            slot
        }
    }
}

/// Builds a native `MenuItem::Checkbox` on the stack and pushes it into `out_vec`
/// via Discord's own `Vec::<MenuItem>::push` or `RawVec::<MenuItem>::grow_one`.
unsafe fn push_native_checkbox(
    out_vec: *mut RustVec,
    label: &str,
    checked: bool,
    action_kind: u64,
    action_arg: u64,
) -> bool {
    let props_new_va = FN_CHECKBOX_PROPS_NEW.load(Ordering::Acquire);
    let push_va = FN_VEC_MENU_PUSH.load(Ordering::Acquire);
    let grow_va = FN_VEC_MENU_GROW_ONE.load(Ordering::Acquire);
    if out_vec.is_null()
        || props_new_va == 0
        || (push_va == 0 && grow_va == 0)
        || !gpui::is_shared_string_ready()
    {
        return false;
    }

    let stride = MENU_ITEM_STRIDE.load(Ordering::Relaxed) as usize;
    let props_off = CHECKBOX_PROPS_OFF.load(Ordering::Relaxed) as usize;
    let props_size = CHECKBOX_PROPS_SIZE.load(Ordering::Relaxed) as usize;
    let disc = CHECKBOX_DISCRIMINANT.load(Ordering::Relaxed) as u64;

    if stride == 0 || stride > 0x400 || props_off < 0x20 || props_off + props_size > stride {
        return false;
    }

    let mut item_buf = [0u8; 0x400];
    let item = item_buf.as_mut_ptr();

    // Construct `SharedString` using Discord's own `SharedString::from` (inline SSO for <=23B labels).
    let label_ss = SharedString::from_str(label);
    let props_new: FnMenuCheckboxPropsNew = std::mem::transmute(props_new_va);
    props_new(
        item.add(props_off),
        &label_ss as *const SharedString,
        1,
        u8::from(checked),
    );

    let data_ptr = alloc_menu_action(action_kind, action_arg) as usize;
    let vtable_ptr = &MENU_CB_VTABLE as *const ArcFnVtable as usize;

    ptr::write_unaligned(item as *mut u64, disc);
    ptr::write_unaligned(item.add(0x08) as *mut u64, 0u64);
    ptr::write_unaligned(item.add(0x10) as *mut usize, data_ptr);
    ptr::write_unaligned(item.add(0x18) as *mut usize, vtable_ptr);

    if push_va != 0 {
        let push_fn: FnVecMenuItemPush = std::mem::transmute(push_va);
        push_fn(out_vec, item);
    } else {
        let v = &mut *out_vec;
        if v.len == v.cap {
            let grow_fn: FnRawVecGrowOne = std::mem::transmute(grow_va);
            grow_fn(out_vec);
        }
        if v.ptr.is_null() || v.len >= v.cap {
            return false;
        }
        ptr::copy_nonoverlapping(item, v.ptr.add(v.len * stride), stride);
        v.len += 1;
    }
    true
}

/// Moves the `added` newly pushed items at the tail of `vec` immediately before the
/// trailing `keep_tail` items (e.g. `[Separator, Voice Settings]` in `AudioDeviceMenu`).
/// Rust `MenuItem`s are trivially relocatable (bitwise movable), matching `Vec::grow`.
unsafe fn relocate_before_tail(vec: *mut RustVec, orig_len: usize, added: usize, keep_tail: usize) {
    if vec.is_null() || added == 0 || keep_tail == 0 || orig_len < keep_tail {
        return;
    }
    let stride = MENU_ITEM_STRIDE.load(Ordering::Relaxed) as usize;
    if stride == 0 || stride > 0x400 || keep_tail > 2 {
        return;
    }
    let v = &*vec;
    if v.ptr.is_null() || v.len < orig_len + added {
        return;
    }

    // Save the `keep_tail` trailing original items (`<= 2 * 0x400 = 2048B`) on the stack.
    let mut saved_tail = [0u8; 0x800];
    let tail_start = orig_len - keep_tail;
    let tail_bytes = keep_tail * stride;
    let added_bytes = added * stride;

    ptr::copy_nonoverlapping(v.ptr.add(tail_start * stride), saved_tail.as_mut_ptr(), tail_bytes);
    ptr::copy(
        v.ptr.add(orig_len * stride),
        v.ptr.add(tail_start * stride),
        added_bytes,
    );
    ptr::copy_nonoverlapping(
        saved_tail.as_ptr(),
        v.ptr.add((tail_start + added) * stride),
        tail_bytes,
    );
}

// ============================================================================
// Detours
// ============================================================================

/// Hooks `UserContextMenu::voice_items` to add a native `Follow User` checkbox
/// right below `Mute`, `Mute Soundboard`, and `Disable Video`.
/// Takes 7 args on Phoenix 2.0 (`out_vec, user_id, client, a4, a5, a6, a7=&App`), forwarding `a8` too for safety.
unsafe extern "C" fn detour_user_voice_items(
    out_vec: *mut RustVec,
    user_id: u64,
    client: *const u8,
    a4: usize,
    a5: usize,
    a6: usize,
    a7: usize,
    a8: usize,
) -> *mut RustVec {
    let orig: FnUserVoiceItems =
        std::mem::transmute(ORIG_USER_VOICE_ITEMS.load(Ordering::Acquire));
    // Capture `&Client` immediately on any right-click so Follow User / Live Broadcast are ready right away!
    follow_user::observe_client_arc(client);
    let ret = orig(out_vec, user_id, client, a4, a5, a6, a7, a8);

    let cfg = config::get();
    if cfg.follow_user_enabled
        && !crate::is_critical_update_locked()
        && user_id != 0
        && user_id != msglog::self_user_id_u64()
        && !out_vec.is_null()
    {
        let checked = follow_user::is_following(user_id);
        let _ = push_native_checkbox(out_vec, "Follow User", checked, ACT_FOLLOW_USER, user_id);
    }

    ret
}

/// Hooks `AudioDeviceMenu::build_items` to inject native `Fake Mute` (Mic `^` popover),
/// `Fake Deafen` / `Auto-Mute` (Headphones `^` popover), and `Fake Camera` (Camera `^` popover)
/// checkboxes right above the bottom separator and `Voice Settings`.
///
/// NOTE: `menu_kind` is a `u8` (`dl`) in Phoenix's ABI — callers leave garbage in the upper
/// 24 bits of `edx`, so declaring it `u8` (and matching `0..=6` from `0xc1c2d90`'s jump table)
/// is essential!
/// Captures `&Client` from a GPUI `&App` pointer via `App::global::<GlobalClient>` so live
/// features (Platform Spoofer Dev instant reconnect, Fake Mute, Follow User) have `&Client`
/// immediately even before any VC event or menu opens.
pub unsafe fn capture_client_from_app(app: *mut u8) {
    if follow_user::client_arc_inner() != 0 || app.is_null() {
        return;
    }
    let g1 = FN_GLOBAL_CLIENT_GET.load(Ordering::Acquire);
    let g2 = FN_GLOBAL_CLIENT_TO_ARC.load(Ordering::Acquire);
    if g1 != 0 && g2 != 0 {
        let f1: FnGlobalClientGet = std::mem::transmute(g1);
        let f2: FnGlobalClientToArc = std::mem::transmute(g2);
        let global = f1(app as *const u8);
        if !global.is_null() {
            let client_ref = f2(global);
            follow_user::observe_client_arc(client_ref);
        }
    }
}

unsafe extern "C" fn detour_audio_device_items(
    out_vec: *mut RustVec,
    menu_kind: u8,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) -> *mut RustVec {
    let orig: FnAudioDeviceBuildItems =
        std::mem::transmute(ORIG_AUDIO_DEVICE_ITEMS.load(Ordering::Acquire));
    capture_client_from_app(a4 as *mut u8);
    let ret = orig(out_vec, menu_kind, a3, a4, a5, a6);

    let cfg = config::get();
    if !cfg.fake_voice_enabled || crate::is_critical_update_locked() || out_vec.is_null() {
        return ret;
    }

    let kind = menu_kind;
    if kind < 32 {
        let bit = 1u32 << (kind as u32);
        if (LOGGED_AUDIO_KINDS.fetch_or(bit, Ordering::Relaxed) & bit) == 0 {
            crate::log_line(&format!(
                "[native_menu] AudioDeviceMenu opened (kind={kind}, items={})",
                (*out_vec).len
            ));
        }
    }

    let orig_len = (*out_vec).len;
    let mut added = 0usize;

    match kind {
        // Input / Microphone `^` popover (kind 5/6 = full mic menu w/ profile & level; 0/3 = input-only)
        0 | 3 | 5 | 6 => {
            if push_native_checkbox(out_vec, "Fake Mute", cfg.fake_voice_mute, ACT_FAKE_MUTE, 0) {
                added += 1;
            }
        }
        // Output / Headphones `^` popover
        1 => {
            if push_native_checkbox(
                out_vec,
                "Fake Deafen",
                cfg.fake_voice_deafen,
                ACT_FAKE_DEAFEN,
                0,
            ) {
                added += 1;
            }
        }
        // Video / Camera `^` popover
        4 => {
            if push_native_checkbox(
                out_vec,
                "Fake Camera",
                cfg.fake_voice_video,
                ACT_FAKE_CAMERA,
                0,
            ) {
                added += 1;
            }
        }
        // Combined input+output popover
        2 => {
            if push_native_checkbox(out_vec, "Fake Mute", cfg.fake_voice_mute, ACT_FAKE_MUTE, 0) {
                added += 1;
            }
            if push_native_checkbox(
                out_vec,
                "Fake Deafen",
                cfg.fake_voice_deafen,
                ACT_FAKE_DEAFEN,
                0,
            ) {
                added += 1;
            }
        }
        _ => {}
    }

    if added > 0 {
        // Place our checkboxes immediately above the trailing `[Separator, Voice Settings]`
        let keep_tail = if orig_len >= 2 {
            2
        } else if orig_len == 1 {
            1
        } else {
            0
        };
        relocate_before_tail(out_vec, orig_len, added, keep_tail);
    }

    ret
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

fn find_leas_to_rva(pe: &PeView, target_rva: u32) -> Vec<u32> {
    let text = pe.text;
    let end = text.len().saturating_sub(7);
    let mut hits = Vec::new();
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

fn raw_e8_targets(pe: &PeView, fb: u32, fe: u32) -> Vec<u32> {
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
            if tgt >= pe.text_rva && (tgt - pe.text_rva) < pe.text.len() as u32 {
                out.push(tgt);
            }
        }
        i += 1;
    }
    out
}

fn fn_references_rva(pe: &PeView, fb: u32, fe: u32, target_rva: u32) -> bool {
    let Some(body) = pe.text_slice(fb, (fe - fb) as usize) else {
        return false;
    };
    let mut i = 0usize;
    while i + 7 <= body.len() {
        let b = body[i];
        if (b == 0x48 || b == 0x4C) && body[i + 1] == 0x8D && (body[i + 2] & 0xC7) == 5 {
            let disp = i32::from_le_bytes([body[i + 3], body[i + 4], body[i + 5], body[i + 6]]);
            let tgt = fb
                .wrapping_add(i as u32)
                .wrapping_add(7)
                .wrapping_add(disp as u32);
            if tgt == target_rva {
                return true;
            }
            i += 7;
        } else {
            i += 1;
        }
    }
    false
}

/// Checks if `fn_rva` is `Vec::<MenuItem>::push` (`55..150`B, `mov ecx, <stride>; ... rep movsb`)
/// or `RawVec::<MenuItem>::grow_one` (`36..95`B, `mov qword [rsp+0x20], <stride>; mov r8d, 1`).
/// Returns `Some((is_full_push, stride))`.
fn extract_vec_push_or_grow(pe: &PeView, fn_rva: u32) -> Option<(bool, u32)> {
    let (fb, fe) = pe.enclosing_function(fn_rva)?;
    let len = fe - fb;
    if fb != fn_rva || !(36..150).contains(&len) {
        return None;
    }
    let body = pe.text_slice(fb, len as usize)?;

    // Case 1: Full `Vec::<MenuItem>::push` (`mov ecx, stride; ... rep movsb`)
    if find_subslice(body, &[0xF3, 0xA4]).is_some() {
        for w in body.windows(5) {
            if w[0] == 0xB9 {
                let stride = u32::from_le_bytes([w[1], w[2], w[3], w[4]]);
                if (0x100..=0x400).contains(&stride) && (stride % 8 == 0) {
                    return Some((true, stride));
                }
            }
        }
    }

    // Case 2: Inlined push calling `RawVec::<MenuItem>::grow_one`:
    // `48 C7 44 24 20 <stride:u32> 41 B8 01 00 00 00` (`mov qword [rsp+0x20], stride; mov r8d, 1`)
    for w in body.windows(15) {
        if w[0] == 0x48
            && w[1] == 0xC7
            && w[2] == 0x44
            && w[3] == 0x24
            && w[4] == 0x20
            && w[9] == 0x41
            && w[10] == 0xB8
            && w[11] == 0x01
            && w[12] == 0x00
            && w[13] == 0x00
            && w[14] == 0x00
        {
            let stride = u32::from_le_bytes([w[5], w[6], w[7], w[8]]);
            if (0x100..=0x400).contains(&stride) && (stride % 8 == 0) {
                return Some((false, stride));
            }
        }
    }
    None
}

/// Extracts `(checkbox_props_new_rva, props_off, props_size, discriminant)` from
/// `MenuItem::checkbox` inner (`~116..124`B, supports both `rep movsb` and `call memcpy`).
fn inspect_checkbox_inner(pe: &PeView, inner_rva: u32) -> Option<(u32, u32, u32, u32)> {
    let (fb, fe) = pe.enclosing_function(inner_rva)?;
    if fb != inner_rva || !(70..240).contains(&(fe - fb)) {
        return None;
    }
    let body = pe.text_slice(fb, (fe - fb) as usize)?;

    // Copy `props_size` bytes via either:
    //   - Stable 2.0: `B9 <props_size:u32> F3 A4` (`mov ecx, sz; rep movsb`)
    //   - Canary 2.0: `41 B8 <props_size:u32> E8` (`mov r8d, sz; call memcpy`)
    let mut props_size = 0u32;
    for w in body.windows(7) {
        if w[0] == 0xB9 && w[5] == 0xF3 && w[6] == 0xA4 {
            let sz = u32::from_le_bytes([w[1], w[2], w[3], w[4]]);
            if (0x100..=0x380).contains(&sz) {
                props_size = sz;
                break;
            }
        }
        if w[0] == 0x41 && w[1] == 0xB8 && w[6] == 0xE8 {
            let sz = u32::from_le_bytes([w[2], w[3], w[4], w[5]]);
            if (0x100..=0x380).contains(&sz) {
                props_size = sz;
                break;
            }
        }
    }
    if props_size == 0 {
        return None;
    }

    // Extract `props_off` from `48 8D 7B <off:u8>` (`lea rdi, [rbx + off]`) or
    // `48 8D 4E <off:u8>` (`lea rcx, [rsi + off]`), default `0x20`
    let mut props_off = 0x20u32;
    for w in body.windows(4) {
        if w[0] == 0x48
            && w[1] == 0x8D
            && (w[2] == 0x7B || w[2] == 0x4E || w[2] == 0x4B || w[2] == 0x7E)
            && (0x18..=0x40).contains(&w[3])
        {
            props_off = w[3] as u32;
            break;
        }
    }

    // Extract `discriminant` from `48 C7 03 <disc:u32>` (`[rbx]`) or `48 C7 06 <disc:u32>` (`[rsi]`)
    let mut disc = 2u32;
    for w in body.windows(7) {
        if w[0] == 0x48 && w[1] == 0xC7 && (w[2] == 0x03 || w[2] == 0x06 || w[2] == 0x07) {
            let d = u32::from_le_bytes([w[3], w[4], w[5], w[6]]);
            if d <= 16 {
                disc = d;
                break;
            }
        }
    }

    // First `E8` target in `inner` is `MenuCheckboxProps::new`
    let calls = raw_e8_targets(pe, fb, fe);
    let props_new_rva = *calls.first()?;

    // Sanity-check `MenuCheckboxProps::new` copies 24-byte `SharedString` (`0F 10 02` = `movups xmm0, [rdx]`)
    let phead = pe.text_slice(props_new_rva, 64)?;
    if find_subslice(phead, &[0x0F, 0x10, 0x02]).is_none() {
        return None;
    }

    Some((props_new_rva, props_off, props_size, disc))
}

fn resolve_user_voice_items(
    pe: &PeView,
) -> (
    Option<u32>,
    Option<u32>,
    Option<u32>,
    Option<u32>,
    u32,
    u32,
    u32,
    u32,
) {
    let stride = 0x210u32;
    let props_off = 0x20u32;
    let props_size = 0x1E0u32;
    let disc = 2u32;

    let Some(mute_sb_off) = find_subslice(pe.rdata, b"MUTE_SOUNDBOARD") else {
        return (None, None, None, None, stride, props_off, props_size, disc);
    };
    let Some(dis_vid_off) = find_subslice(pe.rdata, b"DISABLE_VIDEO") else {
        return (None, None, None, None, stride, props_off, props_size, disc);
    };
    let mute_sb_rva = pe.rdata_rva + mute_sb_off as u32;
    let dis_vid_rva = pe.rdata_rva + dis_vid_off as u32;

    let mut best: Option<(u32, Option<u32>, Option<u32>, Option<u32>, u32, u32, u32, u32)> = None;
    let mut seen_fns: Vec<u32> = Vec::new();

    for lea_rva in find_leas_to_rva(pe, mute_sb_rva) {
        let Some((vfb, vfe)) = pe.enclosing_function(lea_rva) else {
            continue;
        };
        if seen_fns.contains(&vfb) {
            continue;
        }
        seen_fns.push(vfb);
        if !(300..4000).contains(&(vfe - vfb)) || !fn_references_rva(pe, vfb, vfe, dis_vid_rva) {
            continue;
        }

        let mut cur_stride = stride;
        let mut cur_props_off = props_off;
        let mut cur_props_size = props_size;
        let mut cur_disc = disc;
        let mut vec_push_rva: Option<u32> = None;
        let mut vec_grow_rva: Option<u32> = None;
        let mut props_new_rva: Option<u32> = None;

        for tgt in raw_e8_targets(pe, vfb, vfe) {
            if vec_push_rva.is_none() || vec_grow_rva.is_none() {
                if let Some((is_push, st)) = extract_vec_push_or_grow(pe, tgt) {
                    if is_push {
                        vec_push_rva = Some(tgt);
                    } else {
                        vec_grow_rva = Some(tgt);
                    }
                    cur_stride = st;
                    continue;
                }
            }
            if props_new_rva.is_none() {
                // Check direct inner or 1-level wrapper (`MenuItem::checkbox` 20..90B -> inner 70..240B)
                if let Some((pn, po, ps, d)) = inspect_checkbox_inner(pe, tgt) {
                    props_new_rva = Some(pn);
                    cur_props_off = po;
                    cur_props_size = ps;
                    cur_disc = d;
                } else if let Some((wfb, wfe)) = pe.enclosing_function(tgt) {
                    if wfb == tgt && (20..90).contains(&(wfe - wfb)) {
                        for inner in raw_e8_targets(pe, wfb, wfe) {
                            if let Some((pn, po, ps, d)) = inspect_checkbox_inner(pe, inner) {
                                props_new_rva = Some(pn);
                                cur_props_off = po;
                                cur_props_size = ps;
                                cur_disc = d;
                                break;
                            }
                        }
                    }
                }
            }
        }

        if props_new_rva.is_some() {
            return (
                Some(vfb),
                props_new_rva,
                vec_push_rva,
                vec_grow_rva,
                cur_stride,
                cur_props_off,
                cur_props_size,
                cur_disc,
            );
        }
        if best.is_none() && (vec_push_rva.is_some() || vec_grow_rva.is_some()) {
            best = Some((
                vfb,
                props_new_rva,
                vec_push_rva,
                vec_grow_rva,
                cur_stride,
                cur_props_off,
                cur_props_size,
                cur_disc,
            ));
        }
    }

    if let Some((vfb, pn, vp, vg, st, po, ps, d)) = best {
        (Some(vfb), pn, vp, vg, st, po, ps, d)
    } else {
        (None, None, None, None, stride, props_off, props_size, disc)
    }
}

fn resolve_audio_device_items(
    pe: &PeView,
) -> (Option<u32>, Option<u32>, Option<u32>, Option<u32>) {
    let Some(adm_off) = find_subslice(pe.rdata, b"AudioDeviceMenu") else {
        return (None, None, None, None);
    };
    let adm_rva = pe.rdata_rva + adm_off as u32;

    for lea_rva in find_leas_to_rva(pe, adm_rva) {
        let Some((fb, fe)) = pe.enclosing_function(lea_rva) else {
            continue;
        };
        if !(220..1600).contains(&(fe - fb)) {
            continue;
        }
        for tgt in raw_e8_targets(pe, fb, fe) {
            let Some((bfb, bfe)) = pe.enclosing_function(tgt) else {
                continue;
            };
            if bfb != tgt || !(700..4500).contains(&(bfe - bfb)) {
                continue;
            }
            // Confirm this callee builds a `Vec<MenuItem>` via either `Vec::push` or `RawVec::grow_one`
            for c in raw_e8_targets(pe, bfb, bfe) {
                if let Some((is_push, st)) = extract_vec_push_or_grow(pe, c) {
                    return if is_push {
                        (Some(bfb), Some(c), None, Some(st))
                    } else {
                        (Some(bfb), None, Some(c), Some(st))
                    };
                }
            }
        }
    }

    (None, None, None, None)
}

/// Extracts the two prologue calls in `AudioDeviceMenu::build_items` that fetch `&Client` from `&App`:
///   `call fn1; mov rcx, rax; call fn2; mov rax, [rax]; lock inc qword [rax]`
///   (`E8 <d1> 48 89 C1 E8 <d2> 48 8B 00 F0 48 FF 00`)
fn extract_global_client_getters(pe: &PeView, audio_rva: u32) -> (Option<u32>, Option<u32>) {
    let Some(head) = pe.text_slice(audio_rva, 120) else {
        return (None, None);
    };
    let mut i = 0usize;
    while i + 20 <= head.len() {
        if head[i] == 0xE8
            && head[i + 5] == 0x48
            && head[i + 6] == 0x89
            && head[i + 7] == 0xC1
            && head[i + 8] == 0xE8
            && head[i + 13] == 0x48
            && head[i + 14] == 0x8B
            && head[i + 15] == 0x00
            && head[i + 16] == 0xF0
            && head[i + 17] == 0x48
            && head[i + 18] == 0xFF
            && head[i + 19] == 0x00
        {
            let d1 = i32::from_le_bytes([head[i + 1], head[i + 2], head[i + 3], head[i + 4]]);
            let d2 = i32::from_le_bytes([head[i + 9], head[i + 10], head[i + 11], head[i + 12]]);
            let t1 = audio_rva
                .wrapping_add(i as u32)
                .wrapping_add(5)
                .wrapping_add(d1 as u32);
            let t2 = audio_rva
                .wrapping_add((i + 8) as u32)
                .wrapping_add(5)
                .wrapping_add(d2 as u32);
            return (Some(t1), Some(t2));
        }
        i += 1;
    }
    (None, None)
}

pub fn verify_signatures(pe: &PeView) -> ResolvedNativeMenu {
    let (
        user_rva,
        props_new_rva,
        mut vec_push_rva,
        mut vec_grow_rva,
        mut stride,
        props_off,
        props_size,
        disc,
    ) = resolve_user_voice_items(pe);
    let (audio_rva, audio_push_rva, audio_grow_rva, audio_stride) =
        resolve_audio_device_items(pe);
    let (global_client_get_rva, global_client_to_arc_rva) = audio_rva
        .map(|r| extract_global_client_getters(pe, r))
        .unwrap_or((None, None));

    if vec_push_rva.is_none() {
        vec_push_rva = audio_push_rva;
    }
    if vec_grow_rva.is_none() {
        vec_grow_rva = audio_grow_rva;
    }
    if let Some(st) = audio_stride {
        if stride == 0 {
            stride = st;
        }
    }

    ResolvedNativeMenu {
        user_voice_items_rva: user_rva,
        audio_device_items_rva: audio_rva,
        checkbox_props_new_rva: props_new_rva,
        vec_menu_push_rva: vec_push_rva,
        vec_menu_grow_one_rva: vec_grow_rva,
        global_client_get_rva,
        global_client_to_arc_rva,
        item_stride: stride,
        props_off,
        props_size,
        checkbox_discriminant: disc,
    }
}

pub fn init(base: usize, pe: &PeView) {
    let res = verify_signatures(pe);
    MENU_ITEM_STRIDE.store(res.item_stride, Ordering::Release);
    CHECKBOX_PROPS_OFF.store(res.props_off, Ordering::Release);
    CHECKBOX_PROPS_SIZE.store(res.props_size, Ordering::Release);
    CHECKBOX_DISCRIMINANT.store(res.checkbox_discriminant, Ordering::Release);

    if let (Some(g1), Some(g2)) = (res.global_client_get_rva, res.global_client_to_arc_rva) {
        FN_GLOBAL_CLIENT_GET.store(base + g1 as usize, Ordering::Release);
        FN_GLOBAL_CLIENT_TO_ARC.store(base + g2 as usize, Ordering::Release);
    }

    let Some(props_new_rva) = res.checkbox_props_new_rva else {
        crate::log_line(
            "[native_menu] INFO: MenuCheckboxProps::new not resolved on this build; native menu checkboxes skipped.",
        );
        return;
    };
    if res.vec_menu_push_rva.is_none() && res.vec_menu_grow_one_rva.is_none() {
        crate::log_line(
            "[native_menu] INFO: Vec<MenuItem>::push/grow_one not resolved on this build; native menu checkboxes skipped.",
        );
        return;
    }

    FN_CHECKBOX_PROPS_NEW.store(base + props_new_rva as usize, Ordering::Release);
    if let Some(rva) = res.vec_menu_push_rva {
        FN_VEC_MENU_PUSH.store(base + rva as usize, Ordering::Release);
    }
    if let Some(rva) = res.vec_menu_grow_one_rva {
        FN_VEC_MENU_GROW_ONE.store(base + rva as usize, Ordering::Release);
    }
    crate::log_line(&format!(
        "[native_menu] Helpers ready: checkbox_props=0x{props_new_rva:x}, push={:#x}, grow_one={:#x} (stride=0x{:x}, props=+0x{:x}/0x{:x}, disc={})",
        res.vec_menu_push_rva.unwrap_or(0),
        res.vec_menu_grow_one_rva.unwrap_or(0),
        res.item_stride,
        res.props_off,
        res.props_size,
        res.checkbox_discriminant
    ));

    let mut active = 0u32;
    let total = 2u32;
    HOOKS_TOTAL.store(total, Ordering::Release);

    if let Some(rva) = res.user_voice_items_rva {
        let addr = base + rva as usize;
        match unsafe {
            detour::install_hook(addr, detour_user_voice_items as *const () as usize)
        } {
            Ok(h) => {
                ORIG_USER_VOICE_ITEMS.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[native_menu] Hooked UserContextMenu::voice_items @ 0x{addr:x} (rva=0x{rva:x}, stolen={}B)",
                    h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[native_menu] ERROR hooking UserContextMenu::voice_items: {e}"
            )),
        }
    } else {
        crate::log_line("[native_menu] WARN: UserContextMenu::voice_items not found");
    }

    if let Some(rva) = res.audio_device_items_rva {
        let addr = base + rva as usize;
        match unsafe {
            detour::install_hook(addr, detour_audio_device_items as *const () as usize)
        } {
            Ok(h) => {
                ORIG_AUDIO_DEVICE_ITEMS.store(h.trampoline, Ordering::Release);
                active += 1;
                crate::log_line(&format!(
                    "[native_menu] Hooked AudioDeviceMenu::build_items @ 0x{addr:x} (rva=0x{rva:x}, stolen={}B)",
                    h.stolen_len
                ));
            }
            Err(e) => crate::log_line(&format!(
                "[native_menu] ERROR hooking AudioDeviceMenu::build_items: {e}"
            )),
        }
    } else {
        crate::log_line("[native_menu] WARN: AudioDeviceMenu::build_items not found");
    }

    HOOKS_ACTIVE.store(active, Ordering::Release);
    crate::log_line(&format!("[native_menu] Ready: {active}/{total} native menu hooks active."));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relocate_before_tail_preserves_order_and_trailing_separator() {
        MENU_ITEM_STRIDE.store(16, Ordering::Release);
        // Simulate 4 original items [0, 1, 2(Sep), 3(VoiceSettings)] + 2 pushed [4(FakeDeaf), 5(AutoMute)]
        let mut buf = [0u8; 6 * 16];
        for i in 0..6u8 {
            buf[i as usize * 16] = i;
        }
        let mut v = RustVec {
            cap: 6,
            ptr: buf.as_mut_ptr(),
            len: 6,
        };
        unsafe {
            relocate_before_tail(&mut v as *mut RustVec, 4, 2, 2);
        }
        let order: Vec<u8> = (0..6).map(|i| buf[i * 16]).collect();
        assert_eq!(order, vec![0, 1, 4, 5, 2, 3]);
    }
}
