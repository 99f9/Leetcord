//! Native Discord-styled in-app update notification toast.
//!
//! Renders a compact, DPI-aware, per-pixel anti-aliased card anchored inside
//! Discord Phoenix's main window (bottom-right corner, owned by Discord's HWND so
//! it never floats over other applications, never steals focus, and never touches
//! Discord's GPUI render thread).
//!
//! Visibility policy:
//! - `UpdateImportance::Hotfix` (`{optional}` / `{hotfix}`): silent (never shown).
//! - `UpdateImportance::Recommended`: shown with blurple accent, message, 1-click Update/Restart, and dismiss `×`.
//! - `UpdateImportance::Critical`: shown with red accent, message, 1-click Update/Restart, non-dismissible.

#![cfg(windows)]

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::updater::{UpdateImportance, UpdateInfo};

// ============================================================================
// Public Control API
// ============================================================================

static TOAST_THREAD_STARTED: AtomicBool = AtomicBool::new(false);
static DISMISSED_VERSION: OnceLock<Mutex<Option<String>>> = OnceLock::new();

#[derive(Clone, Debug, PartialEq, Eq)]
struct ToastSnapshot {
    version: String,
    importance: UpdateImportance,
    message: String,
    release_url: String,
    staging: bool,
    staged: bool,
    stage_error: Option<String>,
}

fn dismissed_lock() -> &'static Mutex<Option<String>> {
    DISMISSED_VERSION.get_or_init(|| Mutex::new(None))
}

pub fn is_dismissed_for(version: &str) -> bool {
    dismissed_lock()
        .lock()
        .ok()
        .and_then(|g| g.as_deref().map(|v| v == version))
        .unwrap_or(false)
}

pub fn dismiss_for(version: &str) {
    if let Ok(mut g) = dismissed_lock().lock() {
        *g = Some(version.to_string());
    }
}

/// Checks current update state and ensures the in-app toast thread is running
/// whenever a `Recommended` or `Critical` update is available.
pub fn sync_with_update_state() {
    if current_snapshot().is_none() {
        return;
    }
    if TOAST_THREAD_STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        std::thread::spawn(run_toast_loop);
    }
}

fn build_snapshot_from_info(
    info: &UpdateInfo,
    staging: bool,
    staged_version: Option<&str>,
    stage_error: Option<&str>,
) -> Option<ToastSnapshot> {
    if !info.importance.should_notify_in_app() {
        return None;
    }
    if info.importance != UpdateImportance::Critical && is_dismissed_for(&info.latest_version) {
        return None;
    }
    let message = info
        .message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| match info.importance {
            UpdateImportance::Critical => {
                "A critical update is required to keep using Leetcord.".to_string()
            }
            _ => "A new Leetcord update is ready to install.".to_string(),
        });
    let staged = staged_version.is_some_and(|sv| sv == info.latest_version.as_str());
    Some(ToastSnapshot {
        version: info.latest_version.clone(),
        importance: info.importance,
        message,
        release_url: info.release_url.clone(),
        staging,
        staged,
        stage_error: stage_error.map(ToString::to_string),
    })
}

fn current_snapshot() -> Option<ToastSnapshot> {
    let st = crate::update_state_snapshot();
    let info = st.available.as_ref()?;
    build_snapshot_from_info(
        info,
        st.staging,
        st.staged_version.as_deref(),
        st.stage_error.as_deref(),
    )
}

// ============================================================================
// Win32 + GDI+ FFI (zero external crates)
// ============================================================================

type HWND = isize;
type HDC = isize;
type HBITMAP = isize;
type HGDIOBJ = isize;
type HINSTANCE = isize;
type HCURSOR = isize;
type HBRUSH = isize;
type HMODULE = *mut c_void;
type LRESULT = isize;
type WPARAM = usize;
type LPARAM = isize;
type BOOL = i32;
type UINT = u32;
type DWORD = u32;
type ATOM = u16;

const WS_POPUP: DWORD = 0x8000_0000;
const WS_EX_LAYERED: DWORD = 0x0008_0000;
const WS_EX_TOOLWINDOW: DWORD = 0x0000_0080;
const WS_EX_NOACTIVATE: DWORD = 0x0800_0000;

const SW_HIDE: i32 = 0;
const SW_SHOWNOACTIVATE: i32 = 4;

const SWP_NOSIZE: UINT = 0x0001;
const SWP_NOZORDER: UINT = 0x0004;
const SWP_NOACTIVATE: UINT = 0x0010;

const WM_DESTROY: UINT = 0x0002;
const WM_SETCURSOR: UINT = 0x0020;
const WM_MOUSEACTIVATE: UINT = 0x0021;
const WM_TIMER: UINT = 0x0113;
const WM_MOUSEMOVE: UINT = 0x0200;
const WM_LBUTTONDOWN: UINT = 0x0201;
const WM_LBUTTONUP: UINT = 0x0202;
const WM_MOUSELEAVE: UINT = 0x02A3;

const MA_NOACTIVATE: LRESULT = 3;
const HTCLIENT: isize = 1;
const TME_LEAVE: DWORD = 0x0000_0002;

const IDC_ARROW: *const u16 = 32512 as *const u16;
const IDC_HAND: *const u16 = 32649 as *const u16;

const ULW_ALPHA: DWORD = 0x0000_0002;
const AC_SRC_OVER: u8 = 0x00;
const AC_SRC_ALPHA: u8 = 0x01;
const DIB_RGB_COLORS: UINT = 0;
const BI_RGB: DWORD = 0;

const GWL_EXSTYLE: i32 = -20;
const GWLP_USERDATA: i32 = -21;

const TIMER_TICK_ID: usize = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct POINT {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SIZE {
    cx: i32,
    cy: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct MSG {
    hwnd: HWND,
    message: UINT,
    w_param: WPARAM,
    l_param: LPARAM,
    time: DWORD,
    pt: POINT,
    l_private: DWORD,
}

#[repr(C)]
struct WNDCLASSEXW {
    cb_size: UINT,
    style: UINT,
    lpfn_wnd_proc: unsafe extern "system" fn(HWND, UINT, WPARAM, LPARAM) -> LRESULT,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: HINSTANCE,
    h_icon: isize,
    h_cursor: HCURSOR,
    hbr_background: HBRUSH,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: isize,
}

#[repr(C)]
struct TRACKMOUSEEVENT {
    cb_size: DWORD,
    dw_flags: DWORD,
    hwnd_track: HWND,
    dw_hover_time: DWORD,
}

#[repr(C)]
struct BLENDFUNCTION {
    blend_op: u8,
    blend_flags: u8,
    source_constant_alpha: u8,
    alpha_format: u8,
}

#[repr(C)]
struct BITMAPINFOHEADER {
    bi_size: DWORD,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: DWORD,
    bi_size_image: DWORD,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: DWORD,
    bi_clr_important: DWORD,
}

#[repr(C)]
struct BITMAPINFO {
    bmi_header: BITMAPINFOHEADER,
    bmi_colors: [DWORD; 1],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RectF {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl RectF {
    fn contains(&self, px: f32, py: f32) -> bool {
        self.w > 0.0
            && self.h > 0.0
            && px >= self.x
            && px <= self.x + self.w
            && py >= self.y
            && py <= self.y + self.h
    }
}

#[repr(C)]
struct GdiplusStartupInput {
    gdiplus_version: u32,
    debug_event_callback: *const c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> ATOM;
    fn CreateWindowExW(
        dwExStyle: DWORD,
        lpClassName: *const u16,
        lpWindowName: *const u16,
        dwStyle: DWORD,
        x: i32,
        y: i32,
        nWidth: i32,
        nHeight: i32,
        hWndParent: HWND,
        hMenu: isize,
        hInstance: HINSTANCE,
        lpParam: *mut c_void,
    ) -> HWND;
    fn DestroyWindow(hwnd: HWND) -> BOOL;
    fn ShowWindow(hwnd: HWND, nCmdShow: i32) -> BOOL;
    fn SetWindowPos(
        hwnd: HWND,
        hWndInsertAfter: HWND,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        uFlags: UINT,
    ) -> BOOL;
    fn UpdateLayeredWindow(
        hwnd: HWND,
        hdcDst: HDC,
        pptDst: *const POINT,
        psize: *const SIZE,
        hdcSrc: HDC,
        pptSrc: *const POINT,
        crKey: DWORD,
        pblend: *const BLENDFUNCTION,
        dwFlags: DWORD,
    ) -> BOOL;
    fn DefWindowProcW(hwnd: HWND, msg: UINT, wParam: WPARAM, lParam: LPARAM) -> LRESULT;
    fn GetMessageW(lpMsg: *mut MSG, hWnd: HWND, wMsgFilterMin: UINT, wMsgFilterMax: UINT) -> BOOL;
    fn TranslateMessage(lpMsg: *const MSG) -> BOOL;
    fn DispatchMessageW(lpMsg: *const MSG) -> LRESULT;
    fn PostQuitMessage(nExitCode: i32);
    fn SetTimer(hwnd: HWND, nIDEvent: usize, uElapse: UINT, lpTimerFunc: *const c_void) -> usize;
    fn KillTimer(hwnd: HWND, uIDEvent: usize) -> BOOL;
    fn GetWindowLongPtrW(hwnd: HWND, nIndex: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: HWND, nIndex: i32, dwNewLong: isize) -> isize;
    fn GetWindowLongW(hwnd: HWND, nIndex: i32) -> i32;
    fn LoadCursorW(hInstance: HINSTANCE, lpCursorName: *const u16) -> HCURSOR;
    fn SetCursor(hCursor: HCURSOR) -> HCURSOR;
    fn TrackMouseEvent(lpEventTrack: *mut TRACKMOUSEEVENT) -> BOOL;
    fn EnumWindows(
        lpEnumFunc: unsafe extern "system" fn(HWND, LPARAM) -> BOOL,
        lParam: LPARAM,
    ) -> BOOL;
    fn GetWindowThreadProcessId(hwnd: HWND, lpdwProcessId: *mut DWORD) -> DWORD;
    fn IsWindow(hwnd: HWND) -> BOOL;
    fn IsWindowVisible(hwnd: HWND) -> BOOL;
    fn IsIconic(hwnd: HWND) -> BOOL;
    fn GetClientRect(hwnd: HWND, lpRect: *mut RECT) -> BOOL;
    fn ClientToScreen(hwnd: HWND, lpPoint: *mut POINT) -> BOOL;
    fn GetWindowRect(hwnd: HWND, lpRect: *mut RECT) -> BOOL;
    fn GetDC(hwnd: HWND) -> HDC;
    fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: HDC) -> HDC;
    fn DeleteDC(hdc: HDC) -> BOOL;
    fn CreateDIBSection(
        hdc: HDC,
        pbmi: *const BITMAPINFO,
        usage: UINT,
        ppvBits: *mut *mut c_void,
        hSection: isize,
        offset: DWORD,
    ) -> HBITMAP;
    fn SelectObject(hdc: HDC, h: HGDIOBJ) -> HGDIOBJ;
    fn DeleteObject(ho: HGDIOBJ) -> BOOL;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lpModuleName: *const u16) -> isize;
    fn LoadLibraryW(lpLibFileName: *const u16) -> HMODULE;
    fn GetProcAddress(hModule: HMODULE, lpProcName: *const u8) -> *const c_void;
    fn GetCurrentProcessId() -> DWORD;
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn get_window_dpi(hwnd: HWND) -> u32 {
    static GET_DPI_FN: OnceLock<Option<unsafe extern "system" fn(HWND) -> UINT>> = OnceLock::new();
    let f = *GET_DPI_FN.get_or_init(|| unsafe {
        let u32_mod = GetModuleHandleW(wide_z("user32.dll").as_ptr());
        if u32_mod == 0 {
            return None;
        }
        let p = GetProcAddress(u32_mod as HMODULE, b"GetDpiForWindow\0".as_ptr());
        if p.is_null() {
            None
        } else {
            Some(std::mem::transmute(p))
        }
    });
    if let Some(func) = f {
        let dpi = unsafe { func(hwnd) };
        if (72..=384).contains(&dpi) {
            return dpi;
        }
    }
    96
}

// ============================================================================
// Dynamic GDI+ Loader (`gdiplus.dll`)
// ============================================================================

type GpGraphics = *mut c_void;
type GpPath = *mut c_void;
type GpBrush = *mut c_void;
type GpPen = *mut c_void;
type GpFontFamily = *mut c_void;
type GpFont = *mut c_void;
type GpStringFormat = *mut c_void;

struct GdipApi {
    _token: usize,
    create_from_hdc: unsafe extern "system" fn(HDC, *mut GpGraphics) -> i32,
    delete_graphics: unsafe extern "system" fn(GpGraphics) -> i32,
    set_smoothing_mode: unsafe extern "system" fn(GpGraphics, i32) -> i32,
    set_text_rendering_hint: unsafe extern "system" fn(GpGraphics, i32) -> i32,
    create_path: unsafe extern "system" fn(i32, *mut GpPath) -> i32,
    delete_path: unsafe extern "system" fn(GpPath) -> i32,
    add_path_arc: unsafe extern "system" fn(GpPath, f32, f32, f32, f32, f32, f32) -> i32,
    close_path_figure: unsafe extern "system" fn(GpPath) -> i32,
    create_solid_fill: unsafe extern "system" fn(u32, *mut GpBrush) -> i32,
    delete_brush: unsafe extern "system" fn(GpBrush) -> i32,
    fill_path: unsafe extern "system" fn(GpGraphics, GpBrush, GpPath) -> i32,
    create_pen1: unsafe extern "system" fn(u32, f32, i32, *mut GpPen) -> i32,
    delete_pen: unsafe extern "system" fn(GpPen) -> i32,
    draw_path: unsafe extern "system" fn(GpGraphics, GpPen, GpPath) -> i32,
    draw_line: unsafe extern "system" fn(GpGraphics, GpPen, f32, f32, f32, f32) -> i32,
    create_font_family: unsafe extern "system" fn(*const u16, *mut c_void, *mut GpFontFamily) -> i32,
    delete_font_family: unsafe extern "system" fn(GpFontFamily) -> i32,
    create_font: unsafe extern "system" fn(GpFontFamily, f32, i32, i32, *mut GpFont) -> i32,
    delete_font: unsafe extern "system" fn(GpFont) -> i32,
    create_string_format: unsafe extern "system" fn(i32, u16, *mut GpStringFormat) -> i32,
    delete_string_format: unsafe extern "system" fn(GpStringFormat) -> i32,
    set_sf_align: unsafe extern "system" fn(GpStringFormat, i32) -> i32,
    set_sf_line_align: unsafe extern "system" fn(GpStringFormat, i32) -> i32,
    set_sf_trimming: unsafe extern "system" fn(GpStringFormat, i32) -> i32,
    draw_string: unsafe extern "system" fn(
        GpGraphics,
        *const u16,
        i32,
        GpFont,
        *const RectF,
        GpStringFormat,
        GpBrush,
    ) -> i32,
    measure_string: unsafe extern "system" fn(
        GpGraphics,
        *const u16,
        i32,
        GpFont,
        *const RectF,
        GpStringFormat,
        *mut RectF,
        *mut i32,
        *mut i32,
    ) -> i32,
}

unsafe impl Sync for GdipApi {}
unsafe impl Send for GdipApi {}

static GDIP: OnceLock<Option<GdipApi>> = OnceLock::new();

fn gdip() -> Option<&'static GdipApi> {
    GDIP.get_or_init(|| unsafe {
        let m = LoadLibraryW(wide_z("gdiplus.dll").as_ptr());
        if m.is_null() {
            return None;
        }
        macro_rules! sym {
            ($name:literal) => {{
                let p = GetProcAddress(m, concat!($name, "\0").as_ptr());
                if p.is_null() {
                    return None;
                }
                std::mem::transmute(p)
            }};
        }
        let startup: unsafe extern "system" fn(*mut usize, *const GdiplusStartupInput, *mut c_void) -> i32 =
            sym!("GdiplusStartup");
        let input = GdiplusStartupInput {
            gdiplus_version: 1,
            debug_event_callback: ptr::null(),
            suppress_background_thread: 0,
            suppress_external_codecs: 0,
        };
        let mut token: usize = 0;
        if startup(&mut token, &input, ptr::null_mut()) != 0 {
            return None;
        }
        Some(GdipApi {
            _token: token,
            create_from_hdc: sym!("GdipCreateFromHDC"),
            delete_graphics: sym!("GdipDeleteGraphics"),
            set_smoothing_mode: sym!("GdipSetSmoothingMode"),
            set_text_rendering_hint: sym!("GdipSetTextRenderingHint"),
            create_path: sym!("GdipCreatePath"),
            delete_path: sym!("GdipDeletePath"),
            add_path_arc: sym!("GdipAddPathArc"),
            close_path_figure: sym!("GdipClosePathFigure"),
            create_solid_fill: sym!("GdipCreateSolidFill"),
            delete_brush: sym!("GdipDeleteBrush"),
            fill_path: sym!("GdipFillPath"),
            create_pen1: sym!("GdipCreatePen1"),
            delete_pen: sym!("GdipDeletePen"),
            draw_path: sym!("GdipDrawPath"),
            draw_line: sym!("GdipDrawLine"),
            create_font_family: sym!("GdipCreateFontFamilyFromName"),
            delete_font_family: sym!("GdipDeleteFontFamily"),
            create_font: sym!("GdipCreateFont"),
            delete_font: sym!("GdipDeleteFont"),
            create_string_format: sym!("GdipCreateStringFormat"),
            delete_string_format: sym!("GdipDeleteStringFormat"),
            set_sf_align: sym!("GdipSetStringFormatAlign"),
            set_sf_line_align: sym!("GdipSetStringFormatLineAlign"),
            set_sf_trimming: sym!("GdipSetStringFormatTrimming"),
            draw_string: sym!("GdipDrawString"),
            measure_string: sym!("GdipMeasureString"),
        })
    })
    .as_ref()
}

unsafe fn make_rounded_path(g: &GdipApi, r: RectF, radius: f32) -> GpPath {
    let mut path: GpPath = ptr::null_mut();
    (g.create_path)(0, &mut path);
    if path.is_null() {
        return path;
    }
    let rad = radius.min(r.w * 0.5).min(r.h * 0.5).max(0.5);
    let d = rad * 2.0;
    (g.add_path_arc)(path, r.x, r.y, d, d, 180.0, 90.0);
    (g.add_path_arc)(path, r.x + r.w - d, r.y, d, d, 270.0, 90.0);
    (g.add_path_arc)(path, r.x + r.w - d, r.y + r.h - d, d, d, 0.0, 90.0);
    (g.add_path_arc)(path, r.x, r.y + r.h - d, d, d, 90.0, 90.0);
    (g.close_path_figure)(path);
    path
}

unsafe fn fill_rounded_rect(g: &GdipApi, gfx: GpGraphics, r: RectF, radius: f32, argb: u32) {
    let path = make_rounded_path(g, r, radius);
    if path.is_null() {
        return;
    }
    let mut brush: GpBrush = ptr::null_mut();
    if (g.create_solid_fill)(argb, &mut brush) == 0 && !brush.is_null() {
        (g.fill_path)(gfx, brush, path);
        (g.delete_brush)(brush);
    }
    (g.delete_path)(path);
}

unsafe fn stroke_rounded_rect(
    g: &GdipApi,
    gfx: GpGraphics,
    r: RectF,
    radius: f32,
    argb: u32,
    width: f32,
) {
    let path = make_rounded_path(g, r, radius);
    if path.is_null() {
        return;
    }
    let mut pen: GpPen = ptr::null_mut();
    if (g.create_pen1)(argb, width, 2 /* UnitPixel */, &mut pen) == 0 && !pen.is_null() {
        (g.draw_path)(gfx, pen, path);
        (g.delete_pen)(pen);
    }
    (g.delete_path)(path);
}

unsafe fn draw_text_in_rect(
    g: &GdipApi,
    gfx: GpGraphics,
    font: GpFont,
    text: &str,
    rect: RectF,
    argb: u32,
    h_align: i32,
    v_align: i32,
    ellipsis: bool,
) {
    if text.is_empty() || font.is_null() {
        return;
    }
    let utf16: Vec<u16> = text.encode_utf16().collect();
    let mut fmt: GpStringFormat = ptr::null_mut();
    if (g.create_string_format)(0, 0, &mut fmt) != 0 || fmt.is_null() {
        return;
    }
    (g.set_sf_align)(fmt, h_align);
    (g.set_sf_line_align)(fmt, v_align);
    if ellipsis {
        (g.set_sf_trimming)(fmt, 3 /* StringTrimmingEllipsisCharacter */);
    }
    let mut brush: GpBrush = ptr::null_mut();
    if (g.create_solid_fill)(argb, &mut brush) == 0 && !brush.is_null() {
        (g.draw_string)(
            gfx,
            utf16.as_ptr(),
            utf16.len() as i32,
            font,
            &rect,
            fmt,
            brush,
        );
        (g.delete_brush)(brush);
    }
    (g.delete_string_format)(fmt);
}

unsafe fn measure_text_size(
    g: &GdipApi,
    gfx: GpGraphics,
    font: GpFont,
    text: &str,
    max_w: f32,
    max_h: f32,
) -> (f32, f32) {
    if text.is_empty() || font.is_null() {
        return (0.0, 0.0);
    }
    let utf16: Vec<u16> = text.encode_utf16().collect();
    let mut fmt: GpStringFormat = ptr::null_mut();
    if (g.create_string_format)(0, 0, &mut fmt) != 0 || fmt.is_null() {
        return (0.0, 0.0);
    }
    let layout = RectF {
        x: 0.0,
        y: 0.0,
        w: max_w,
        h: max_h,
    };
    let mut bounds = RectF::default();
    let mut chars = 0i32;
    let mut lines = 0i32;
    (g.measure_string)(
        gfx,
        utf16.as_ptr(),
        utf16.len() as i32,
        font,
        &layout,
        fmt,
        &mut bounds,
        &mut chars,
        &mut lines,
    );
    (g.delete_string_format)(fmt);
    (bounds.w, bounds.h)
}

// ============================================================================
// Find Discord's Main Visible Top-Level Window (current process only)
// ============================================================================

struct MainWinSearch {
    pid: DWORD,
    best_hwnd: HWND,
    best_area: i64,
}

unsafe extern "system" fn enum_discord_windows(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam as *mut MainWinSearch);
    let mut wpid: DWORD = 0;
    GetWindowThreadProcessId(hwnd, &mut wpid);
    if wpid != ctx.pid {
        return 1;
    }
    if IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as DWORD;
    if (ex & WS_EX_TOOLWINDOW) != 0 {
        return 1;
    }
    let mut rc = RECT::default();
    if GetWindowRect(hwnd, &mut rc) == 0 {
        return 1;
    }
    let w = (rc.right - rc.left) as i64;
    let h = (rc.bottom - rc.top) as i64;
    if w >= 400 && h >= 300 {
        let area = w * h;
        if area > ctx.best_area {
            ctx.best_area = area;
            ctx.best_hwnd = hwnd;
        }
    }
    1
}

fn find_discord_main_hwnd() -> Option<HWND> {
    let mut search = MainWinSearch {
        pid: unsafe { GetCurrentProcessId() },
        best_hwnd: 0,
        best_area: 0,
    };
    unsafe {
        EnumWindows(enum_discord_windows, &mut search as *mut MainWinSearch as LPARAM);
    }
    if search.best_hwnd != 0 {
        Some(search.best_hwnd)
    } else {
        None
    }
}

// ============================================================================
// Toast Window State, Hit Testing & Layered Rendering
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum HoverTarget {
    None,
    PrimaryBtn,
    SecondaryBtn,
    CloseBtn,
}

struct ToastWindowState {
    owner_hwnd: HWND,
    snap: Option<ToastSnapshot>,
    hover: HoverTarget,
    pressed: HoverTarget,
    tracking_leave: bool,
    visible: bool,
    anim_ticks: u32,
    dpi: u32,
    dib_w: i32,
    dib_h: i32,
    last_x: i32,
    last_y: i32,
    btn_primary: RectF,
    btn_secondary: RectF,
    btn_close: RectF,
}

impl ToastWindowState {
    fn new(owner_hwnd: HWND) -> Self {
        Self {
            owner_hwnd,
            snap: None,
            hover: HoverTarget::None,
            pressed: HoverTarget::None,
            tracking_leave: false,
            visible: false,
            anim_ticks: 0,
            dpi: get_window_dpi(owner_hwnd),
            dib_w: 0,
            dib_h: 0,
            last_x: i32::MIN,
            last_y: i32::MIN,
            btn_primary: RectF::default(),
            btn_secondary: RectF::default(),
            btn_close: RectF::default(),
        }
    }

    fn hit_test(&self, x: f32, y: f32) -> HoverTarget {
        if self.btn_close.contains(x, y) {
            HoverTarget::CloseBtn
        } else if self.btn_primary.contains(x, y) {
            HoverTarget::PrimaryBtn
        } else if self.btn_secondary.contains(x, y) {
            HoverTarget::SecondaryBtn
        } else {
            HoverTarget::None
        }
    }
}

fn open_url_in_browser(url: &str) {
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: HWND,
            lpOperation: *const u16,
            lpFile: *const u16,
            lpParameters: *const u16,
            lpDirectory: *const u16,
            nShowCmd: i32,
        ) -> *mut c_void;
    }
    let op = wide_z("open");
    let target = wide_z(url);
    unsafe {
        ShellExecuteW(0, op.as_ptr(), target.as_ptr(), ptr::null(), ptr::null(), 1);
    }
}

unsafe fn render_and_position(hwnd: HWND, st: &mut ToastWindowState, force_redraw: bool) {
    let Some(snap) = st.snap.clone() else {
        if st.visible {
            ShowWindow(hwnd, SW_HIDE);
            st.visible = false;
        }
        return;
    };

    if IsWindow(st.owner_hwnd) == 0 {
        DestroyWindow(hwnd);
        return;
    }
    if IsWindowVisible(st.owner_hwnd) == 0 || IsIconic(st.owner_hwnd) != 0 {
        if st.visible {
            ShowWindow(hwnd, SW_HIDE);
            st.visible = false;
        }
        return;
    }

    let mut client = RECT::default();
    if GetClientRect(st.owner_hwnd, &mut client) == 0 {
        return;
    }
    let cw = client.right - client.left;
    let ch = client.bottom - client.top;
    if cw < 320 || ch < 180 {
        if st.visible {
            ShowWindow(hwnd, SW_HIDE);
            st.visible = false;
        }
        return;
    }

    let dpi = get_window_dpi(st.owner_hwnd);
    let dpi_changed = dpi != st.dpi;
    st.dpi = dpi;
    let scale = (dpi as f32) / 96.0;
    let s = |v: f32| -> f32 { v * scale };

    let shadow_pad = s(14.0).round() as i32;
    let card_w = s(332.0).round();

    let Some(g) = gdip() else {
        return;
    };

    // Measure wrapped body height on a scratch HDC first so card height fits the message tightly
    let screen_dc = GetDC(0);
    let mem_dc = CreateCompatibleDC(screen_dc);
    let mut fam: GpFontFamily = ptr::null_mut();
    (g.create_font_family)(wide_z("Segoe UI").as_ptr(), ptr::null_mut(), &mut fam);
    if fam.is_null() {
        (g.create_font_family)(wide_z("Arial").as_ptr(), ptr::null_mut(), &mut fam);
    }

    let mut f_title: GpFont = ptr::null_mut();
    let mut f_badge: GpFont = ptr::null_mut();
    let mut f_body: GpFont = ptr::null_mut();
    let mut f_btn: GpFont = ptr::null_mut();
    let mut f_err: GpFont = ptr::null_mut();
    if !fam.is_null() {
        (g.create_font)(fam, s(13.5), 1 /* Bold */, 2, &mut f_title);
        (g.create_font)(fam, s(9.5), 1 /* Bold */, 2, &mut f_badge);
        (g.create_font)(fam, s(12.2), 0 /* Regular */, 2, &mut f_body);
        (g.create_font)(fam, s(11.8), 1 /* Bold */, 2, &mut f_btn);
        (g.create_font)(fam, s(11.0), 0 /* Regular */, 2, &mut f_err);
    }

    let msg_max_w = card_w - s(36.0);
    let (_, raw_msg_h) = {
        let mut scratch_gfx: GpGraphics = ptr::null_mut();
        (g.create_from_hdc)(mem_dc, &mut scratch_gfx);
        let res = if !scratch_gfx.is_null() {
            let m = measure_text_size(g, scratch_gfx, f_body, &snap.message, msg_max_w, s(56.0));
            (g.delete_graphics)(scratch_gfx);
            m
        } else {
            (msg_max_w, s(20.0))
        };
        res
    };
    let msg_h = raw_msg_h.clamp(s(18.0), s(54.0)).ceil();
    let err_h = if snap.stage_error.is_some() {
        s(18.0).ceil()
    } else {
        0.0
    };
    let card_h = (s(40.0) + msg_h + err_h + s(46.0)).round();

    let dib_w = card_w as i32 + shadow_pad * 2;
    let dib_h = card_h as i32 + shadow_pad * 2;

    // Ease-out slide-in over first 8 ticks (~240ms)
    let anim_t = ((st.anim_ticks as f32) / 8.0).min(1.0);
    let ease = 1.0 - (1.0 - anim_t).powi(3);
    let slide_y = ((1.0 - ease) * s(12.0)).round() as i32;
    let alpha = ((ease * 255.0).round() as u32).clamp(24, 255) as u8;

    let mut br = POINT {
        x: client.right,
        y: client.bottom,
    };
    ClientToScreen(st.owner_hwnd, &mut br);
    let margin = s(18.0).round() as i32;
    let target_x = br.x - (card_w as i32) - margin - shadow_pad;
    let target_y = br.y - (card_h as i32) - margin - shadow_pad + slide_y;

    let pos_changed = target_x != st.last_x || target_y != st.last_y;
    let size_changed = dib_w != st.dib_w || dib_h != st.dib_h;
    if !force_redraw && !dpi_changed && !size_changed && anim_t >= 1.0 && st.visible {
        if pos_changed {
            SetWindowPos(
                hwnd,
                0,
                target_x,
                target_y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            st.last_x = target_x;
            st.last_y = target_y;
        }
        if !f_title.is_null() { (g.delete_font)(f_title); }
        if !f_badge.is_null() { (g.delete_font)(f_badge); }
        if !f_body.is_null() { (g.delete_font)(f_body); }
        if !f_btn.is_null() { (g.delete_font)(f_btn); }
        if !f_err.is_null() { (g.delete_font)(f_err); }
        if !fam.is_null() { (g.delete_font_family)(fam); }
        DeleteDC(mem_dc);
        ReleaseDC(0, screen_dc);
        return;
    }

    let bmi = BITMAPINFO {
        bmi_header: BITMAPINFOHEADER {
            bi_size: std::mem::size_of::<BITMAPINFOHEADER>() as DWORD,
            bi_width: dib_w,
            bi_height: -dib_h, // top-down DIB
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: BI_RGB,
            bi_size_image: 0,
            bi_x_pels_per_meter: 0,
            bi_y_pels_per_meter: 0,
            bi_clr_used: 0,
            bi_clr_important: 0,
        },
        bmi_colors: [0],
    };
    let mut bits: *mut c_void = ptr::null_mut();
    let hbm = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
    if hbm != 0 && !bits.is_null() {
        ptr::write_bytes(bits as *mut u8, 0, (dib_w * dib_h * 4) as usize);
        let old_bm = SelectObject(mem_dc, hbm);

        let mut gfx: GpGraphics = ptr::null_mut();
        if (g.create_from_hdc)(mem_dc, &mut gfx) == 0 && !gfx.is_null() {
            (g.set_smoothing_mode)(gfx, 4 /* AntiAlias */);
            (g.set_text_rendering_hint)(gfx, 4 /* AntiAliasGridFit */);

            let cx = shadow_pad as f32;
            let cy = shadow_pad as f32;
            let card_rect = RectF {
                x: cx,
                y: cy,
                w: card_w,
                h: card_h,
            };
            let radius = s(10.0);

            // Soft multi-layer drop shadow
            for (inflate, dy, sh_alpha) in [
                (s(8.0), s(5.0), 0x0Au32),
                (s(5.0), s(4.0), 0x14u32),
                (s(3.0), s(2.5), 0x1Eu32),
                (s(1.0), s(1.0), 0x2Cu32),
            ] {
                fill_rounded_rect(
                    g,
                    gfx,
                    RectF {
                        x: cx - inflate,
                        y: cy - inflate + dy,
                        w: card_w + inflate * 2.0,
                        h: card_h + inflate * 2.0,
                    },
                    radius + inflate * 0.6,
                    sh_alpha << 24,
                );
            }

            let is_critical = snap.importance == UpdateImportance::Critical;
            let accent = if is_critical { 0xFFF2_3F42 } else { 0xFF58_65F2 };
            let card_bg = 0xF718_191C;
            let card_border = if is_critical { 0xAA6A_272A } else { 0xFF31_3338 };

            // Card fill + crisp 1px border
            fill_rounded_rect(g, gfx, card_rect, radius, card_bg);
            stroke_rounded_rect(g, gfx, card_rect, radius, card_border, s(1.0));

            // Left accent strip (Discord-style status stripe)
            fill_rounded_rect(
                g,
                gfx,
                RectF {
                    x: cx + s(5.0),
                    y: cy + s(11.0),
                    w: s(3.0),
                    h: card_h - s(22.0),
                },
                s(1.5),
                accent,
            );

            // Header: "Leetcord v1.0.3" + badge pill
            let title_text = format!("Leetcord {}", snap.version);
            let (title_w, _) = measure_text_size(g, gfx, f_title, &title_text, s(180.0), s(22.0));
            draw_text_in_rect(
                g,
                gfx,
                f_title,
                &title_text,
                RectF {
                    x: cx + s(17.0),
                    y: cy + s(12.0),
                    w: title_w + s(6.0),
                    h: s(20.0),
                },
                0xFFF2_F3F5,
                0,
                1,
                false,
            );

            let badge_label = if is_critical { "CRITICAL" } else { "RECOMMENDED" };
            let (badge_tw, _) = measure_text_size(g, gfx, f_badge, badge_label, s(120.0), s(16.0));
            let badge_rect = RectF {
                x: cx + s(17.0) + title_w + s(6.0),
                y: cy + s(13.5),
                w: badge_tw + s(10.0),
                h: s(16.5),
            };
            let (badge_bg, badge_bd, badge_fg) = if is_critical {
                (0x30F2_3F42, 0x70F2_3F42, 0xFFFF_8A8E)
            } else {
                (0x3058_65F2, 0x7058_65F2, 0xFFA6_AEFF)
            };
            fill_rounded_rect(g, gfx, badge_rect, s(4.0), badge_bg);
            stroke_rounded_rect(g, gfx, badge_rect, s(4.0), badge_bd, s(0.9));
            draw_text_in_rect(g, gfx, f_badge, badge_label, badge_rect, badge_fg, 1, 1, false);

            // Close button (top-right, ONLY for Recommended)
            if !is_critical {
                let close_sz = s(22.0);
                let close_rect = RectF {
                    x: cx + card_w - close_sz - s(10.0),
                    y: cy + s(10.0),
                    w: close_sz,
                    h: close_sz,
                };
                st.btn_close = close_rect;
                if st.hover == HoverTarget::CloseBtn {
                    let bg = if st.pressed == HoverTarget::CloseBtn {
                        0xFF3B_3D44
                    } else {
                        0xFF2B_2D31
                    };
                    fill_rounded_rect(g, gfx, close_rect, s(5.0), bg);
                }
                let x_col = if st.hover == HoverTarget::CloseBtn {
                    0xFFF2_F3F5
                } else {
                    0xFF94_9BA4
                };
                let mut pen: GpPen = ptr::null_mut();
                if (g.create_pen1)(x_col, s(1.5), 2, &mut pen) == 0 && !pen.is_null() {
                    let pad = s(6.5);
                    (g.draw_line)(
                        gfx,
                        pen,
                        close_rect.x + pad,
                        close_rect.y + pad,
                        close_rect.x + close_rect.w - pad,
                        close_rect.y + close_rect.h - pad,
                    );
                    (g.draw_line)(
                        gfx,
                        pen,
                        close_rect.x + close_rect.w - pad,
                        close_rect.y + pad,
                        close_rect.x + pad,
                        close_rect.y + close_rect.h - pad,
                    );
                    (g.delete_pen)(pen);
                }
            } else {
                st.btn_close = RectF::default();
            }

            // Release message body
            draw_text_in_rect(
                g,
                gfx,
                f_body,
                &snap.message,
                RectF {
                    x: cx + s(17.0),
                    y: cy + s(37.0),
                    w: msg_max_w,
                    h: msg_h + s(4.0),
                },
                0xFFB5_BAC1,
                0,
                0,
                true,
            );

            // Optional error line
            if let Some(ref err) = snap.stage_error {
                draw_text_in_rect(
                    g,
                    gfx,
                    f_err,
                    err,
                    RectF {
                        x: cx + s(17.0),
                        y: cy + s(38.0) + msg_h,
                        w: msg_max_w,
                        h: s(16.0),
                    },
                    0xFFFA_777C,
                    0,
                    0,
                    true,
                );
            }

            // Action buttons row
            let btn_y = cy + card_h - s(38.0);
            let btn_h = s(26.0);
            let primary_label = if snap.staging {
                "Downloading..."
            } else if snap.staged {
                "Restart & Apply"
            } else if snap.stage_error.is_some() {
                "Retry Update"
            } else {
                "Update Now"
            };
            let (p_tw, _) = measure_text_size(g, gfx, f_btn, primary_label, s(160.0), btn_h);
            let primary_rect = RectF {
                x: cx + s(17.0),
                y: btn_y,
                w: (p_tw + s(22.0)).max(s(96.0)),
                h: btn_h,
            };
            let primary_bg = if snap.staging {
                0xFF3C_45A5
            } else if snap.staged {
                if st.hover == HoverTarget::PrimaryBtn {
                    0xFF1A_6334
                } else {
                    0xFF24_8046
                }
            } else if is_critical {
                if st.hover == HoverTarget::PrimaryBtn {
                    0xFFA1_2828
                } else {
                    0xFFDA_373C
                }
            } else if st.hover == HoverTarget::PrimaryBtn {
                0xFF47_52C4
            } else {
                0xFF58_65F2
            };
            fill_rounded_rect(g, gfx, primary_rect, s(5.0), primary_bg);
            draw_text_in_rect(
                g,
                gfx,
                f_btn,
                primary_label,
                primary_rect,
                if snap.staging { 0xFFD0_D5FF } else { 0xFFFF_FFFF },
                1,
                1,
                false,
            );
            st.btn_primary = if snap.staging {
                RectF::default()
            } else {
                primary_rect
            };

            let sec_label = "Release Notes";
            let (s_tw, _) = measure_text_size(g, gfx, f_btn, sec_label, s(140.0), btn_h);
            let sec_rect = RectF {
                x: primary_rect.x + primary_rect.w + s(8.0),
                y: btn_y,
                w: s_tw + s(20.0),
                h: btn_h,
            };
            let sec_bg = if st.hover == HoverTarget::SecondaryBtn {
                0xFF38_3A40
            } else {
                0xFF2B_2D31
            };
            fill_rounded_rect(g, gfx, sec_rect, s(5.0), sec_bg);
            stroke_rounded_rect(g, gfx, sec_rect, s(5.0), 0xFF3F_4147, s(0.9));
            draw_text_in_rect(g, gfx, f_btn, sec_label, sec_rect, 0xFFDB_DEE1, 1, 1, false);
            st.btn_secondary = sec_rect;

            (g.delete_graphics)(gfx);
        }

        let dst_pt = POINT {
            x: target_x,
            y: target_y,
        };
        let dst_sz = SIZE {
            cx: dib_w,
            cy: dib_h,
        };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            blend_op: AC_SRC_OVER,
            blend_flags: 0,
            source_constant_alpha: alpha,
            alpha_format: AC_SRC_ALPHA,
        };
        UpdateLayeredWindow(
            hwnd,
            screen_dc,
            &dst_pt,
            &dst_sz,
            mem_dc,
            &src_pt,
            0,
            &blend,
            ULW_ALPHA,
        );

        SelectObject(mem_dc, old_bm);
        DeleteObject(hbm);
        st.dib_w = dib_w;
        st.dib_h = dib_h;
        st.last_x = target_x;
        st.last_y = target_y;
    }

    if !st.visible {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        st.visible = true;
    }

    if !f_title.is_null() { (g.delete_font)(f_title); }
    if !f_badge.is_null() { (g.delete_font)(f_badge); }
    if !f_body.is_null() { (g.delete_font)(f_body); }
    if !f_btn.is_null() { (g.delete_font)(f_btn); }
    if !f_err.is_null() { (g.delete_font)(f_err); }
    if !fam.is_null() { (g.delete_font_family)(fam); }
    DeleteDC(mem_dc);
    ReleaseDC(0, screen_dc);
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToastWindowState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE,
        WM_SETCURSOR => {
            if (lparam & 0xFFFF) == HTCLIENT {
                let cursor = if st.hover != HoverTarget::None {
                    LoadCursorW(0, IDC_HAND)
                } else {
                    LoadCursorW(0, IDC_ARROW)
                };
                if cursor != 0 {
                    SetCursor(cursor);
                    return 1;
                }
            }
        }
        WM_MOUSEMOVE => {
            if !st.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cb_size: std::mem::size_of::<TRACKMOUSEEVENT>() as DWORD,
                    dw_flags: TME_LEAVE,
                    hwnd_track: hwnd,
                    dw_hover_time: 0,
                };
                TrackMouseEvent(&mut tme);
                st.tracking_leave = true;
            }
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let next = st.hit_test(x, y);
            if next != st.hover {
                st.hover = next;
                render_and_position(hwnd, st, true);
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            st.tracking_leave = false;
            if st.hover != HoverTarget::None || st.pressed != HoverTarget::None {
                st.hover = HoverTarget::None;
                st.pressed = HoverTarget::None;
                render_and_position(hwnd, st, true);
            }
            return 0;
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            st.pressed = st.hit_test(x, y);
            render_and_position(hwnd, st, true);
            return 0;
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let hit = st.hit_test(x, y);
            let clicked = if hit == st.pressed { hit } else { HoverTarget::None };
            st.pressed = HoverTarget::None;

            if let Some(ref snap) = st.snap.clone() {
                match clicked {
                    HoverTarget::CloseBtn if snap.importance != UpdateImportance::Critical => {
                        dismiss_for(&snap.version);
                        st.snap = None;
                        ShowWindow(hwnd, SW_HIDE);
                        st.visible = false;
                        return 0;
                    }
                    HoverTarget::PrimaryBtn => {
                        if snap.staged {
                            if let Err(e) = crate::trigger_apply_and_restart() {
                                crate::log_line(&format!("[toast] apply & restart error: {e}"));
                            }
                        } else if !snap.staging {
                            crate::trigger_download_and_stage();
                        }
                    }
                    HoverTarget::SecondaryBtn => {
                        open_url_in_browser(&snap.release_url);
                    }
                    _ => {}
                }
            }
            render_and_position(hwnd, st, true);
            return 0;
        }
        WM_TIMER if wparam == TIMER_TICK_ID => {
            if IsWindow(st.owner_hwnd) == 0 {
                DestroyWindow(hwnd);
                return 0;
            }
            let next_snap = current_snapshot();
            let changed = next_snap != st.snap;
            if changed {
                let was_none = st.snap.is_none();
                st.snap = next_snap;
                if was_none && st.snap.is_some() {
                    st.anim_ticks = 0;
                }
            }
            if st.snap.is_some() {
                if st.anim_ticks < 8 {
                    st.anim_ticks += 1;
                    render_and_position(hwnd, st, true);
                } else {
                    render_and_position(hwnd, st, changed);
                }
            } else if st.visible {
                ShowWindow(hwnd, SW_HIDE);
                st.visible = false;
            }
            return 0;
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_TICK_ID);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = Box::from_raw(ptr);
            PostQuitMessage(0);
            return 0;
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

static CLASS_COUNTER: AtomicU32 = AtomicU32::new(0);

fn run_toast_loop() {
    // Wait up to 30 seconds for Discord's main window to appear
    let mut owner_hwnd = None;
    for _ in 0..120 {
        if let Some(h) = find_discord_main_hwnd() {
            owner_hwnd = Some(h);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let Some(owner) = owner_hwnd else {
        TOAST_THREAD_STARTED.store(false, Ordering::Release);
        return;
    };

    if gdip().is_none() {
        crate::log_line("[toast] gdiplus.dll unavailable; skipping in-app update notification");
        TOAST_THREAD_STARTED.store(false, Ordering::Release);
        return;
    }

    let cls_seq = CLASS_COUNTER.fetch_add(1, Ordering::Relaxed);
    let class_name = wide_z(&format!("LeetcordUpdateToast_{}_{}", unsafe { GetCurrentProcessId() }, cls_seq));
    let h_inst = unsafe { GetModuleHandleW(ptr::null()) };

    let wc = WNDCLASSEXW {
        cb_size: std::mem::size_of::<WNDCLASSEXW>() as UINT,
        style: 0,
        lpfn_wnd_proc: toast_wnd_proc,
        cb_cls_extra: 0,
        cb_wnd_extra: 0,
        h_instance: h_inst,
        h_icon: 0,
        h_cursor: unsafe { LoadCursorW(0, IDC_ARROW) },
        hbr_background: 0,
        lpsz_menu_name: ptr::null(),
        lpsz_class_name: class_name.as_ptr(),
        h_icon_sm: 0,
    };
    unsafe {
        RegisterClassExW(&wc);
    }

    let title = wide_z("Leetcord Update");
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            owner,
            0,
            h_inst,
            ptr::null_mut(),
        )
    };
    if hwnd == 0 {
        crate::log_line("[toast] CreateWindowExW failed");
        TOAST_THREAD_STARTED.store(false, Ordering::Release);
        return;
    }

    let mut state = Box::new(ToastWindowState::new(owner));
    state.snap = current_snapshot();
    let state_ptr = Box::into_raw(state);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        render_and_position(hwnd, &mut *state_ptr, true);
        SetTimer(hwnd, TIMER_TICK_ID, 33, ptr::null());
    }

    crate::log_line("[toast] In-app update notification active");

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    unsafe {
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    TOAST_THREAD_STARTED.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_info(imp: UpdateImportance, msg: Option<&str>) -> UpdateInfo {
        UpdateInfo {
            current_version: "v1.0.2".into(),
            latest_version: "v1.0.3".into(),
            release_url: "https://github.com/99f9/leetcord/releases/tag/v1.0.3".into(),
            exe_download_url: None,
            dll_download_url: None,
            zip_download_url: None,
            message: msg.map(ToString::to_string),
            importance: imp,
        }
    }

    #[test]
    fn visibility_policy_only_shows_recommended_and_critical() {
        let opt = mk_info(UpdateImportance::Hotfix, Some("Quiet hotfix"));
        assert!(build_snapshot_from_info(&opt, false, None, None).is_none());

        let rec = mk_info(UpdateImportance::Recommended, Some("Fixes auto-updater"));
        let snap = build_snapshot_from_info(&rec, false, None, None).unwrap();
        assert_eq!(snap.importance, UpdateImportance::Recommended);
        assert_eq!(snap.message, "Fixes auto-updater");

        let crit = mk_info(UpdateImportance::Critical, Some("Required compatibility fix"));
        let csnap = build_snapshot_from_info(&crit, false, Some("v1.0.3"), None).unwrap();
        assert_eq!(csnap.importance, UpdateImportance::Critical);
        assert!(csnap.staged);
        assert_eq!(csnap.message, "Required compatibility fix");
    }

    #[test]
    fn dismiss_hides_recommended_but_never_hides_critical() {
        dismiss_for("v9.9.9");
        let mut rec = mk_info(UpdateImportance::Recommended, Some("Note"));
        rec.latest_version = "v9.9.9".into();
        assert!(build_snapshot_from_info(&rec, false, None, None).is_none());

        let mut crit = mk_info(UpdateImportance::Critical, Some("Must update"));
        crit.latest_version = "v9.9.9".into();
        assert!(build_snapshot_from_info(&crit, false, None, None).is_some());
    }
}
