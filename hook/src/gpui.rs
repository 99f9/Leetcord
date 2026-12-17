//! Safe Rust wrapper around Discord Phoenix's native GPUI & Mana UI primitives.
//!
//! All function pointers are resolved dynamically by `offsets.rs` (zero hardcoded RVAs).
//! Allows building 100% native built-in Discord Settings UI (layouts, cards, Mana text,
//! Mana buttons with click callbacks, and instant GPUI `App::notify` re-renders)
//! directly inside `host::section::main` with ZERO external Win32 windows.

#![allow(dead_code)]

use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::offsets::SettingsOffsets;

// ============================================================================
// Resolved Function Table (initialized once from SettingsOffsets + module base)
// ============================================================================

static FN_SHARED_STRING_FROM: AtomicUsize = AtomicUsize::new(0);
static FN_GPUI_DIV: AtomicUsize = AtomicUsize::new(0);
static FN_DIV_INTO_ANY: AtomicUsize = AtomicUsize::new(0);
static FN_SHARED_STRING_INTO_ANY: AtomicUsize = AtomicUsize::new(0);
static FN_DIV_PUSH_ANY: AtomicUsize = AtomicUsize::new(0);
static FN_DIV_STYLE: AtomicUsize = AtomicUsize::new(0);
static STYLE_SHIFT: AtomicUsize = AtomicUsize::new(0);
static FN_MANA_TEXT_NEW: AtomicUsize = AtomicUsize::new(0);
static FN_DIV_CHILD_MANA_TEXT: AtomicUsize = AtomicUsize::new(0);
static FN_MANA_BUTTON_NEW: AtomicUsize = AtomicUsize::new(0);
static FN_DIV_CHILD_MANA_BUTTON: AtomicUsize = AtomicUsize::new(0);
static FN_RGBA_TO_HSLA: AtomicUsize = AtomicUsize::new(0);
static FN_APP_NOTIFY: AtomicUsize = AtomicUsize::new(0);
static STATIC_PANIC_LOC: AtomicUsize = AtomicUsize::new(0);

static MANA_BUTTON_VARIANT_OFF: AtomicU32 = AtomicU32::new(0x323);
static MANA_BUTTON_SIZE_OFF: AtomicU32 = AtomicU32::new(0x31d);
static MANA_BUTTON_ON_CLICK_OFF: AtomicU32 = AtomicU32::new(0x298);

// Saved UserSettings entity handle so button clicks / keyboard input trigger instant GPUI re-renders
static USER_SETTINGS_APP: AtomicUsize = AtomicUsize::new(0);
static USER_SETTINGS_ENTITY_IDX: AtomicU32 = AtomicU32::new(0);
static USER_SETTINGS_ENTITY_GEN: AtomicU32 = AtomicU32::new(0);

pub fn init(base: usize, off: &SettingsOffsets) {
    FN_SHARED_STRING_FROM.store(base + off.shared_string_from_rva as usize, Ordering::Release);
    FN_GPUI_DIV.store(base + off.gpui_div_rva as usize, Ordering::Release);
    FN_DIV_INTO_ANY.store(base + off.div_into_any_rva as usize, Ordering::Release);
    FN_SHARED_STRING_INTO_ANY.store(
        if off.shared_string_into_any_rva != 0 {
            base + off.shared_string_into_any_rva as usize
        } else {
            0
        },
        Ordering::Release,
    );
    FN_DIV_PUSH_ANY.store(base + off.div_push_any_rva as usize, Ordering::Release);
    FN_DIV_STYLE.store(
        if off.div_style_rva != 0 {
            base + off.div_style_rva as usize
        } else {
            0
        },
        Ordering::Release,
    );
    STYLE_SHIFT.store(off.style_shift as usize, Ordering::Release);
    FN_MANA_TEXT_NEW.store(base + off.mana_text_new_rva as usize, Ordering::Release);
    FN_DIV_CHILD_MANA_TEXT.store(base + off.div_child_mana_text_rva as usize, Ordering::Release);
    FN_MANA_BUTTON_NEW.store(base + off.mana_button_new_rva as usize, Ordering::Release);
    FN_DIV_CHILD_MANA_BUTTON.store(
        base + off.div_child_mana_button_rva as usize,
        Ordering::Release,
    );
    FN_RGBA_TO_HSLA.store(base + off.rgba_to_hsla_rva as usize, Ordering::Release);
    FN_APP_NOTIFY.store(base + off.app_notify_rva as usize, Ordering::Release);
    STATIC_PANIC_LOC.store(base + off.panic_location_rva as usize, Ordering::Release);
    MANA_BUTTON_VARIANT_OFF.store(off.mana_button_variant_off, Ordering::Release);
    MANA_BUTTON_SIZE_OFF.store(off.mana_button_size_off, Ordering::Release);
    MANA_BUTTON_ON_CLICK_OFF.store(off.mana_button_on_click_off, Ordering::Release);
}

/// Record the current `Context<UserSettings>` (`app: *mut App`, `entity_idx: u32`, `entity_gen: u32`)
/// captured from `host::section::main`'s 6th argument (`a6`).
pub unsafe fn capture_user_settings_ctx(ctx_ptr: *mut u8) {
    if ctx_ptr.is_null() {
        return;
    }
    let app = ptr::read_unaligned(ctx_ptr as *const usize);
    let idx = ptr::read_unaligned(ctx_ptr.add(8) as *const u32);
    let gen_id = ptr::read_unaligned(ctx_ptr.add(12) as *const u32);
    if app != 0 {
        USER_SETTINGS_APP.store(app, Ordering::Release);
        USER_SETTINGS_ENTITY_IDX.store(idx, Ordering::Release);
        USER_SETTINGS_ENTITY_GEN.store(gen_id, Ordering::Release);
    }
}

/// Trigger an immediate GPUI re-render of the `UserSettings` view using the provided `&mut App`.
pub unsafe fn notify_user_settings(app: *mut u8) {
    let f_addr = FN_APP_NOTIFY.load(Ordering::Acquire);
    let idx = USER_SETTINGS_ENTITY_IDX.load(Ordering::Acquire);
    let gen_id = USER_SETTINGS_ENTITY_GEN.load(Ordering::Acquire);
    if f_addr != 0 && !app.is_null() && idx != 0 {
        let f: unsafe extern "C" fn(*mut u8, u32, u32) = std::mem::transmute(f_addr);
        f(app, idx, gen_id);
    }
}

/// Trigger a GPUI re-render on the main UI thread (e.g. from `WM_CHAR` before GPUI borrows `App`).
pub unsafe fn notify_user_settings_from_main_thread() {
    let app = USER_SETTINGS_APP.load(Ordering::Acquire) as *mut u8;
    notify_user_settings(app);
}

// ============================================================================
// Raw GPUI / Mana Value Containers (exact verified byte sizes)
// ============================================================================

pub fn is_shared_string_ready() -> bool {
    FN_SHARED_STRING_FROM.load(Ordering::Acquire) != 0
}

#[repr(C, align(8))]
pub struct SharedString {
    pub raw: [u8; 24],
}

impl SharedString {
    /// Constructs a GPUI `SharedString` by copying `s` (inline SSO <= 23B, Discord Arc<str> >= 24B).
    pub unsafe fn from_str(s: &str) -> Self {
        let mut out = SharedString { raw: [0u8; 24] };
        let f: unsafe extern "C" fn(*mut u8, *const u8, usize) -> *mut u8 =
            std::mem::transmute(FN_SHARED_STRING_FROM.load(Ordering::Acquire));
        f(out.raw.as_mut_ptr(), s.as_ptr(), s.len());
        out
    }
}

#[repr(C, align(16))]
pub struct AnyElement {
    pub raw: [u8; 32],
}

#[repr(C, align(8))]
pub struct ManaText {
    /// Oversized buffer (`0x400` B) safely accommodates Beta, Stable 2.0, and Canary 2.0 `ManaText` layouts.
    pub raw: [u8; 0x400],
}

/// Native Discord Mana typography presets (verified from `phoenix.rs` & `authorized_apps.rs`).
#[derive(Clone, Copy)]
#[repr(u16)]
pub enum TextVariant {
    /// Section / card title (`text-md/semibold`)
    HeadingMd = 0x13,
    /// Standard body / description (`text-sm/normal`)
    BodySm = 0x0F,
    /// Small caption / badge (`text-xs/medium`)
    CaptionXs = 0x0D,
}

/// Native Discord Mana semantic text colors (adapts automatically to Dark/Darker/Midnight/Light!).
#[derive(Clone, Copy)]
#[repr(u32)]
pub enum TextTone {
    /// Primary high-contrast text (white in dark themes, dark in light theme)
    Primary = 1,
    /// Secondary muted text
    Muted = 2,
    /// Subtle / tertiary text
    Subtle = 4,
}

impl ManaText {
    pub unsafe fn new(text: &str, variant: TextVariant, tone: TextTone) -> Self {
        let mut ss = SharedString::from_str(text);
        let mut out = ManaText { raw: [0u8; 0x400] };
        let f: unsafe extern "C" fn(*mut u8, u16, *mut u8, *const u8) -> *mut u8 =
            std::mem::transmute(FN_MANA_TEXT_NEW.load(Ordering::Acquire));
        let loc = STATIC_PANIC_LOC.load(Ordering::Acquire) as *const u8;
        f(out.raw.as_mut_ptr(), variant as u16, ss.raw.as_mut_ptr(), loc);
        // Set semantic theme color at +0x2d8
        ptr::write_unaligned(out.raw.as_mut_ptr().add(0x2d8) as *mut u32, tone as u32);
        out
    }
}

// ============================================================================
// Native Discord ManaButton (`size = 0x328`) + Pinned Static Click Handler Pool
// ============================================================================

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum ButtonVariant {
    /// Discord Blurple primary CTA (e.g. Install, active filter)
    Primary = 0,
    /// Discord subtle gray secondary button (e.g. inactive filter, Offsets, Re-scan)
    Secondary = 1,
    /// Solid crimson danger button
    CriticalPrimary = 2,
    /// Outlined / subtle crimson danger button (e.g. Remove)
    CriticalSecondary = 3,
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum ButtonSize {
    Sm = 0,
    Md = 1,
}

#[repr(C, align(8))]
pub struct ManaButton {
    /// Oversized buffer (`0x400` B) safely accommodates Beta (`0x328` B),
    /// Phoenix 2.0 Stable (`0x330` B), Canary (`0x358` B), and future growth.
    pub raw: [u8; 0x400],
}

/// Action dispatched when any native Plugin Hub `ManaButton` is clicked.
#[derive(Clone, Copy, Debug)]
pub struct ClickAction {
    pub kind: u32,
    pub arg: u32,
}

type ClickHandlerFn = fn(action: ClickAction, app: *mut u8);
static REGISTERED_CLICK_HANDLER: AtomicUsize = AtomicUsize::new(0);

pub fn register_click_handler(handler: ClickHandlerFn) {
    REGISTERED_CLICK_HANDLER.store(handler as usize, Ordering::Release);
}

#[repr(C, align(8))]
struct ClickArcInner {
    strong: AtomicUsize,
    weak: AtomicUsize,
    kind: AtomicU32,
    arg: AtomicU32,
}

const CLICK_POOL_CAP: usize = 512;
static CLICK_POOL_CURSOR: AtomicUsize = AtomicUsize::new(0);

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY_SLOT: ClickArcInner = ClickArcInner {
    strong: AtomicUsize::new(0x1000_0000),
    weak: AtomicUsize::new(0x1000_0000),
    kind: AtomicU32::new(0),
    arg: AtomicU32::new(0),
};

static CLICK_POOL: [ClickArcInner; CLICK_POOL_CAP] = [EMPTY_SLOT; CLICK_POOL_CAP];

/// Call at the start of every render pass of `Plugin Hub` to recycle click callback slots.
pub fn begin_frame_click_pool() {
    CLICK_POOL_CURSOR.store(0, Ordering::SeqCst);
}

#[repr(C)]
struct FnVtable {
    drop_in_place: unsafe extern "C" fn(*mut u8),
    size: usize,
    align: usize,
    call_once: unsafe extern "C" fn(*mut u8, *const u8, *mut u8, *mut u8),
    call_mut: unsafe extern "C" fn(*mut u8, *const u8, *mut u8, *mut u8),
    call: unsafe extern "C" fn(*const u8, *const u8, *mut u8, *mut u8),
}

unsafe extern "C" fn click_noop_drop(_: *mut u8) {}

unsafe extern "C" fn click_trampoline_mut(
    data: *mut u8,
    event: *const u8,
    window: *mut u8,
    app: *mut u8,
) {
    click_trampoline(data as *const u8, event, window, app);
}

unsafe extern "C" fn click_trampoline(
    data: *const u8,
    _event: *const u8,
    _window: *mut u8,
    app: *mut u8,
) {
    if data.is_null() {
        return;
    }
    let kind = ptr::read_unaligned(data as *const u32);
    let arg = ptr::read_unaligned(data.add(4) as *const u32);
    let h = REGISTERED_CLICK_HANDLER.load(Ordering::Acquire);
    if h != 0 {
        let handler: ClickHandlerFn = std::mem::transmute(h);
        handler(ClickAction { kind, arg }, app);
    }
}

static CLICK_VTABLE: FnVtable = FnVtable {
    drop_in_place: click_noop_drop,
    size: 8,
    align: 8,
    call_once: click_trampoline_mut,
    call_mut: click_trampoline_mut,
    call: click_trampoline,
};

impl ManaButton {
    /// Create a native Discord Mana button.
    /// `id` MUST be a `&'static str` (stored as `ElementId::Name(&'static str)`).
    pub unsafe fn new(
        id: &'static str,
        label: &str,
        variant: ButtonVariant,
        size: ButtonSize,
        on_click: Option<ClickAction>,
    ) -> Self {
        let mut ss = SharedString::from_str(label);
        let mut out = ManaButton { raw: [0u8; 0x400] };
        let f: unsafe extern "C" fn(*mut u8, *const u8, usize, *mut u8) -> *mut u8 =
            std::mem::transmute(FN_MANA_BUTTON_NEW.load(Ordering::Acquire));
        f(out.raw.as_mut_ptr(), id.as_ptr(), id.len(), ss.raw.as_mut_ptr());

        // Set ButtonVariant & ButtonSize using auto-detected offsets (Beta: 0x323/0x31d, Stable: 0x32c/0x325, Canary: 0x355/0x34e)
        let var_off = MANA_BUTTON_VARIANT_OFF.load(Ordering::Relaxed) as usize;
        let sz_off = MANA_BUTTON_SIZE_OFF.load(Ordering::Relaxed) as usize;
        let click_off = MANA_BUTTON_ON_CLICK_OFF.load(Ordering::Relaxed) as usize;
        if var_off < out.raw.len() {
            *out.raw.as_mut_ptr().add(var_off) = variant as u8;
        }
        if sz_off < out.raw.len() {
            *out.raw.as_mut_ptr().add(sz_off) = size as u8;
        }

        // Wire native GPUI on_click fat pointer (Beta: +0x298, Stable: +0x2c0, Canary: +0x2e8)
        if let Some(act) = on_click {
            let slot_idx = CLICK_POOL_CURSOR.fetch_add(1, Ordering::AcqRel);
            if slot_idx < CLICK_POOL_CAP && click_off + 16 <= out.raw.len() {
                let slot = &CLICK_POOL[slot_idx];
                // Keep refcount huge so Discord's Arc::drop never deallocates our static slot
                slot.strong.store(0x1000_0000, Ordering::Relaxed);
                slot.weak.store(0x1000_0000, Ordering::Relaxed);
                slot.kind.store(act.kind, Ordering::Relaxed);
                slot.arg.store(act.arg, Ordering::Release);

                let arc_ptr = slot as *const ClickArcInner as usize;
                let vtable_ptr = &CLICK_VTABLE as *const FnVtable as usize;
                ptr::write_unaligned(out.raw.as_mut_ptr().add(click_off) as *mut usize, arc_ptr);
                ptr::write_unaligned(
                    out.raw.as_mut_ptr().add(click_off + 8) as *mut usize,
                    vtable_ptr,
                );
            }
        }
        out
    }
}

// ============================================================================
// Native GPUI `Div` (`size = 0x88`) with Ergonomic Builder API
// ============================================================================

#[repr(C, align(8))]
pub struct Div {
    pub raw: [u8; 0x88],
}

#[inline]
fn px_length(px: f32) -> u64 {
    (px.to_bits() as u64) << 32
}

#[inline]
fn rel_length(frac: f32) -> u64 {
    ((frac.to_bits() as u64) << 32) | 2
}

pub unsafe fn rgba_to_hsla(rgba: u32) -> [f32; 4] {
    let mut hsla = [0.0f32; 4];
    let f_addr = FN_RGBA_TO_HSLA.load(Ordering::Acquire);
    if f_addr != 0 {
        let f: unsafe extern "C" fn(*mut f32, u32) = std::mem::transmute(f_addr);
        f(hsla.as_mut_ptr(), rgba);
    }
    hsla
}

impl Div {
    pub unsafe fn new() -> Self {
        let mut out = Div { raw: [0u8; 0x88] };
        let f: unsafe extern "C" fn(*mut u8, *const u8) -> *mut u8 =
            std::mem::transmute(FN_GPUI_DIV.load(Ordering::Acquire));
        let loc = STATIC_PANIC_LOC.load(Ordering::Acquire) as *const u8;
        f(out.raw.as_mut_ptr(), loc);
        out
    }

    #[inline]
    unsafe fn style_mut(&mut self) -> *mut u8 {
        let f_addr = FN_DIV_STYLE.load(Ordering::Acquire);
        if f_addr != 0 {
            let f: unsafe extern "C" fn(*mut u8) -> *mut u8 = std::mem::transmute(f_addr);
            f(self.raw.as_mut_ptr())
        } else {
            // Inlined equivalent verified across Beta & Phoenix 2.0: `*( (*(div + 0x8)) + 0x410 )`
            let inner = ptr::read_unaligned(self.raw.as_ptr().add(8) as *const *const u8);
            ptr::read_unaligned(inner.add(0x410) as *const *mut u8)
        }
    }

    #[inline]
    fn shift() -> usize {
        STYLE_SHIFT.load(Ordering::Relaxed)
    }

    pub unsafe fn flex(mut self) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        *st.add(0x277 + s) = 1; // Display::Flex
        self
    }

    pub unsafe fn flex_col(mut self) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        *st.add(0x277 + s) = 1;
        *st.add(0x278 + s) = 1; // FlexDirection::Column
        self
    }

    pub unsafe fn flex_row(mut self) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        *st.add(0x277 + s) = 1;
        *st.add(0x278 + s) = 0; // FlexDirection::Row
        self
    }

    pub unsafe fn flex_wrap(mut self) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        *st.add(0x27d + s) = 1; // FlexWrap::Wrap
        self
    }

    pub unsafe fn items_center(mut self) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        *st.add(0x279 + s) = 4; // AlignItems::Center
        self
    }

    pub unsafe fn items_start(mut self) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        *st.add(0x279 + s) = 1; // AlignItems::Start
        self
    }

    pub unsafe fn justify_center(mut self) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        *st.add(0x27c + s) = 4; // JustifyContent::Center
        self
    }

    pub unsafe fn justify_between(mut self) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        *st.add(0x27c + s) = 6; // JustifyContent::SpaceBetween
        self
    }

    pub unsafe fn flex_1(mut self) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0xf0 + s) as *mut u32, 1);
        ptr::write_unaligned(st.add(0xf4 + s) as *mut f32, 1.0);
        ptr::write_unaligned(st.add(0xf8 + s) as *mut u32, 1);
        ptr::write_unaligned(st.add(0xfc + s) as *mut f32, 1.0);
        self
    }

    pub unsafe fn shrink_0(mut self) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0xf8 + s) as *mut u32, 1);
        ptr::write_unaligned(st.add(0xfc + s) as *mut f32, 0.0);
        self
    }

    pub unsafe fn min_w_0(mut self) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x1f8 + s) as *mut u64, 0);
        self
    }

    pub unsafe fn min_w_px(mut self, w: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x1f8 + s) as *mut u64, px_length(w));
        self
    }

    pub unsafe fn w_full(mut self) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x1e8 + s) as *mut u64, rel_length(1.0));
        self
    }

    pub unsafe fn w_px(mut self, w: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x1e8 + s) as *mut u64, px_length(w));
        self
    }

    pub unsafe fn h_px(mut self, h: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x1f0 + s) as *mut u64, px_length(h));
        self
    }

    pub unsafe fn p(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        let v = px_length(px);
        ptr::write_unaligned(st.add(0x198 + s) as *mut u64, v);
        ptr::write_unaligned(st.add(0x1a0 + s) as *mut u64, v);
        ptr::write_unaligned(st.add(0x1a8 + s) as *mut u64, v);
        ptr::write_unaligned(st.add(0x1b0 + s) as *mut u64, v);
        self
    }

    pub unsafe fn px(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        let v = px_length(px);
        ptr::write_unaligned(st.add(0x1a0 + s) as *mut u64, v);
        ptr::write_unaligned(st.add(0x1b0 + s) as *mut u64, v);
        self
    }

    pub unsafe fn py(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        let v = px_length(px);
        ptr::write_unaligned(st.add(0x198 + s) as *mut u64, v);
        ptr::write_unaligned(st.add(0x1a8 + s) as *mut u64, v);
        self
    }

    pub unsafe fn pt(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x198 + s) as *mut u64, px_length(px));
        self
    }

    pub unsafe fn pb(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x1a8 + s) as *mut u64, px_length(px));
        self
    }

    pub unsafe fn pl(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x1b0 + s) as *mut u64, px_length(px));
        self
    }

    pub unsafe fn pr(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x1a0 + s) as *mut u64, px_length(px));
        self
    }

    pub unsafe fn gap(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        let v = px_length(px);
        ptr::write_unaligned(st.add(0x1b8 + s) as *mut u64, v);
        ptr::write_unaligned(st.add(0x1c0 + s) as *mut u64, v);
        self
    }

    pub unsafe fn rounded(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        for off in [0x130usize, 0x138, 0x140, 0x148] {
            ptr::write_unaligned(st.add(off + s) as *mut u32, 0);
            ptr::write_unaligned(st.add(off + s + 4) as *mut f32, px);
        }
        self
    }

    pub unsafe fn border(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        for off in [0x110usize, 0x118, 0x120, 0x128] {
            ptr::write_unaligned(st.add(off + s) as *mut u32, 0);
            ptr::write_unaligned(st.add(off + s + 4) as *mut f32, px);
        }
        self
    }

    pub unsafe fn border_t(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x110 + s) as *mut u32, 0);
        ptr::write_unaligned(st.add(0x114 + s) as *mut f32, px);
        self
    }

    pub unsafe fn border_b(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x120 + s) as *mut u32, 0);
        ptr::write_unaligned(st.add(0x124 + s) as *mut f32, px);
        self
    }

    pub unsafe fn border_l(mut self, px: f32) -> Self {
        let s = Self::shift();
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x128 + s) as *mut u32, 0);
        ptr::write_unaligned(st.add(0x12c + s) as *mut f32, px);
        self
    }

    /// Custom text foreground color (`0xRRGGBBAA`) inherited by `child_str(...)`!
    pub unsafe fn text_color(mut self, rgba: u32) -> Self {
        let s = Self::shift();
        let hsla = rgba_to_hsla(rgba);
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x88 + s) as *mut u32, 1); // Option::Some
        ptr::write_unaligned(st.add(0x8c + s) as *mut [f32; 4], hsla);
        self
    }

    /// Exact font size in pixels (`AbsoluteLength::Pixels`, unshifted `+0x38`).
    pub unsafe fn font_size(mut self, px: f32) -> Self {
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x38) as *mut u32, 0);
        ptr::write_unaligned(st.add(0x3c) as *mut f32, px);
        self
    }

    /// Exact line height in pixels (unshifted `+0x58`).
    pub unsafe fn line_height(mut self, px: f32) -> Self {
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x58) as *mut u64, px_length(px));
        self
    }

    /// Custom font family inherited by `child_str(...)` (`Option<SharedString>`, unshifted `+0x60`).
    ///
    /// Verified identical across Stable 2.0, Canary 2.0, and Legacy Beta 0.1 (`Styled::font_family`):
    /// `+0x60` stores a 24-byte `Option<SharedString>` where tag byte `0xFF` = `None` and `< 25` = SSO.
    /// Only writes when the slot is empty (`0xFF`) or SSO (`< 25`) so an existing `Arc<str>` is never leaked.
    pub unsafe fn font_family(mut self, family: &str) -> Self {
        let trimmed = family.trim();
        if trimmed.is_empty() || !is_shared_string_ready() {
            return self;
        }
        let st = self.style_mut();
        let cur_tag = *st.add(0x60);
        if cur_tag == 0xFF || cur_tag < 25 {
            let ss = SharedString::from_str(trimmed);
            ptr::copy_nonoverlapping(ss.raw.as_ptr(), st.add(0x60), 24);
        }
        self
    }

    /// Conditionally applies `font_family` when `Some(non_empty)`.
    pub unsafe fn font_family_opt(self, family: Option<&str>) -> Self {
        match family {
            Some(f) if !f.trim().is_empty() => self.font_family(f),
            _ => self,
        }
    }

    /// Background color (`0xRRGGBBAA`).
    pub unsafe fn bg(mut self, rgba: u32) -> Self {
        let s = Self::shift();
        let hsla = rgba_to_hsla(rgba);
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x150 + s) as *mut u64, 0); // Fill::Color
        ptr::write_unaligned(st.add(0x158 + s) as *mut [f32; 4], hsla);
        ptr::write_bytes(st.add(0x168 + s), 0, 0x30);
        self
    }

    /// Border color (`0xRRGGBBAA`).
    pub unsafe fn border_color(mut self, rgba: u32) -> Self {
        let s = Self::shift();
        let hsla = rgba_to_hsla(rgba);
        let st = self.style_mut();
        ptr::write_unaligned(st.add(0x250 + s) as *mut u32, 1); // Option::Some
        ptr::write_unaligned(st.add(0x254 + s) as *mut [f32; 4], hsla);
        self
    }

    /// Append raw text (`SharedString`) that inherits `text_color`, `font_size`, and `line_height`!
    /// Falls back gracefully to `ManaText` if `shared_string_into_any` wasn't resolved.
    pub unsafe fn child_str(mut self, text: &str) -> Self {
        let ss_into = FN_SHARED_STRING_INTO_ANY.load(Ordering::Acquire);
        if ss_into != 0 {
            let mut ss = SharedString::from_str(text);
            let mut any = AnyElement { raw: [0u8; 32] };
            let f_into: unsafe extern "C" fn(*mut u8, *mut u8) -> *mut u8 =
                std::mem::transmute(ss_into);
            f_into(any.raw.as_mut_ptr(), ss.raw.as_mut_ptr());
            let f_push: unsafe extern "C" fn(*mut u8, *mut u8) =
                std::mem::transmute(FN_DIV_PUSH_ANY.load(Ordering::Acquire));
            f_push(self.raw.as_mut_ptr().add(0x40), any.raw.as_mut_ptr());
            self
        } else {
            self.child_text(ManaText::new(text, TextVariant::BodySm, TextTone::Primary))
        }
    }

    /// Append a child `Div` (moves `child` into this `Div`).
    pub unsafe fn child_div(mut self, child: Div) -> Self {
        let mut any = child.into_any_element();
        let f: unsafe extern "C" fn(*mut u8, *mut u8) =
            std::mem::transmute(FN_DIV_PUSH_ANY.load(Ordering::Acquire));
        f(self.raw.as_mut_ptr().add(0x40), any.raw.as_mut_ptr());
        self
    }

    /// Append a native Discord `ManaText` child (moves `text` into this `Div`).
    pub unsafe fn child_text(mut self, mut text: ManaText) -> Self {
        let mut out = Div { raw: [0u8; 0x88] };
        let f: unsafe extern "C" fn(*mut u8, *mut u8, *mut u8) -> *mut u8 =
            std::mem::transmute(FN_DIV_CHILD_MANA_TEXT.load(Ordering::Acquire));
        f(
            out.raw.as_mut_ptr(),
            self.raw.as_mut_ptr(),
            text.raw.as_mut_ptr(),
        );
        out
    }

    /// Append a native Discord `ManaButton` child (moves `btn` into this `Div`).
    pub unsafe fn child_button(mut self, mut btn: ManaButton) -> Self {
        let mut out = Div { raw: [0u8; 0x88] };
        let f: unsafe extern "C" fn(*mut u8, *mut u8, *mut u8) -> *mut u8 =
            std::mem::transmute(FN_DIV_CHILD_MANA_BUTTON.load(Ordering::Acquire));
        f(
            out.raw.as_mut_ptr(),
            self.raw.as_mut_ptr(),
            btn.raw.as_mut_ptr(),
        );
        out
    }

    /// Convert this `Div` into a GPUI `AnyElement` (`out_ptr` = `host::section::main`'s return slot).
    pub unsafe fn into_any_element(mut self) -> AnyElement {
        let mut out = AnyElement { raw: [0u8; 32] };
        let f: unsafe extern "C" fn(*mut u8, *mut u8) -> *mut u8 =
            std::mem::transmute(FN_DIV_INTO_ANY.load(Ordering::Acquire));
        f(out.raw.as_mut_ptr(), self.raw.as_mut_ptr());
        out
    }

    /// Write this `Div` directly into `host::section::main`'s `out: *mut AnyElement`.
    pub unsafe fn write_into_any_element(mut self, out_ptr: *mut u8) -> *mut u8 {
        let f: unsafe extern "C" fn(*mut u8, *mut u8) -> *mut u8 =
            std::mem::transmute(FN_DIV_INTO_ANY.load(Ordering::Acquire));
        f(out_ptr, self.raw.as_mut_ptr())
    }
}
