//! Leetcord Setup — Native Windows Executable Installer (Concept 10: Ceramic Halo)
//!
//! Zero-dependency Rust Win32 + DWM rounded frameless window hosting Microsoft Edge WebView2
//! directly via `EmbeddedBrowserWebView.dll`, wired to a real native Windows installation,
//! update, and uninstallation engine.

#![windows_subsystem = "windows"]
#![allow(non_snake_case, non_camel_case_types)]

mod backend;
mod webview2;

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::thread;
use std::time::Instant;

use webview2::{to_wide, BOOL, HWND, RECT};

const UI_HTML: &str = include_str!("ui.html");

const WINDOW_WIDTH_DIP: i32 = 560;
const WINDOW_HEIGHT_CLOSED_DIP: i32 = 548;

const WS_POPUP: u32 = 0x8000_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const WS_EX_APPWINDOW: u32 = 0x0004_0000;

const CS_HREDRAW: u32 = 0x0002;
const CS_VREDRAW: u32 = 0x0001;
const CS_DROPSHADOW: u32 = 0x0002_0000;

const WM_DESTROY: u32 = 0x0002;
const WM_MOVE: u32 = 0x0003;
const WM_SIZE: u32 = 0x0005;
const WM_CLOSE: u32 = 0x0010;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_NCLBUTTONDOWN: u32 = 0x00A1;
const WM_TIMER: u32 = 0x0113;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_APP_JS_EVENT: u32 = 0x8000 + 10;
const WM_APP_SMOKE_DONE: u32 = 0x8000 + 11;
const RESIZE_TIMER_ID: usize = 1;

const HTCAPTION: usize = 2;
const SW_SHOW: i32 = 5;
const SW_MINIMIZE: i32 = 6;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const IDC_ARROW: usize = 32512;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;
const COINIT_APARTMENTTHREADED: u32 = 0x2;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_ROUND: u32 = 2;
const DWMWA_BORDER_COLOR: u32 = 34;

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static SMOKE_MODE: AtomicBool = AtomicBool::new(false);
static SMOKE_OK: AtomicBool = AtomicBool::new(false);

#[repr(C)]
struct WNDCLASSEXW {
    cbSize: u32,
    style: u32,
    lpfnWndProc: Option<unsafe extern "system" fn(HWND, u32, usize, isize) -> isize>,
    cbClsExtra: i32,
    cbWndExtra: i32,
    hInstance: *mut c_void,
    hIcon: *mut c_void,
    hCursor: *mut c_void,
    hbrBackground: *mut c_void,
    lpszMenuName: *const u16,
    lpszClassName: *const u16,
    hIconSm: *mut c_void,
}

#[repr(C)]
struct POINT {
    x: i32,
    y: i32,
}

#[repr(C)]
struct MSG {
    hwnd: HWND,
    message: u32,
    wParam: usize,
    lParam: isize,
    time: u32,
    pt: POINT,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lpModuleName: *const u16) -> *mut c_void;
    fn AttachConsole(dwProcessId: u32) -> BOOL;
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pvReserved: *mut c_void, dwCoInit: u32) -> i32;
    fn CoUninitialize();
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        dwExStyle: u32,
        lpClassName: *const u16,
        lpWindowName: *const u16,
        dwStyle: u32,
        X: i32,
        Y: i32,
        nWidth: i32,
        nHeight: i32,
        hWndParent: HWND,
        hMenu: *mut c_void,
        hInstance: *mut c_void,
        lpParam: *mut c_void,
    ) -> HWND;
    fn ShowWindow(hWnd: HWND, nCmdShow: i32) -> BOOL;
    fn UpdateWindow(hWnd: HWND) -> BOOL;
    fn GetMessageW(lpMsg: *mut MSG, hWnd: HWND, wMsgFilterMin: u32, wMsgFilterMax: u32) -> BOOL;
    fn TranslateMessage(lpMsg: *const MSG) -> BOOL;
    fn DispatchMessageW(lpMsg: *const MSG) -> isize;
    fn DefWindowProcW(hWnd: HWND, Msg: u32, wParam: usize, lParam: isize) -> isize;
    fn PostQuitMessage(nExitCode: i32);
    fn PostMessageW(hWnd: HWND, Msg: u32, wParam: usize, lParam: isize) -> BOOL;
    fn SendMessageW(hWnd: HWND, Msg: u32, wParam: usize, lParam: isize) -> isize;
    fn LoadCursorW(hInstance: *mut c_void, lpCursorName: *const u16) -> *mut c_void;
    fn GetSystemMetrics(nIndex: i32) -> i32;
    fn ReleaseCapture() -> BOOL;
    fn GetWindowRect(hWnd: HWND, lpRect: *mut RECT) -> BOOL;
    fn SetWindowPos(
        hWnd: HWND,
        hWndInsertAfter: HWND,
        X: i32,
        Y: i32,
        cx: i32,
        cy: i32,
        uFlags: u32,
    ) -> BOOL;
    fn GetDpiForWindow(hwnd: HWND) -> u32;
    fn SetTimer(hWnd: HWND, nIDEvent: usize, uElapse: u32, lpTimerFunc: *const c_void) -> usize;
    fn KillTimer(hWnd: HWND, uIDEvent: usize) -> BOOL;
    fn MessageBoxW(hWnd: HWND, lpText: *const u16, lpCaption: *const u16, uType: u32) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateSolidBrush(color: u32) -> *mut c_void;
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: HWND,
        dwAttribute: u32,
        pvAttribute: *const c_void,
        cbAttribute: u32,
    ) -> i32;
}

fn send_js_event(hwnd: HWND, json: String) {
    let boxed = Box::into_raw(Box::new(json));
    unsafe {
        PostMessageW(hwnd, WM_APP_JS_EVENT, 0, boxed as isize);
    }
}

fn dpi_scale(hwnd: HWND, dip: i32) -> i32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let dpi = if dpi == 0 { 96 } else { dpi };
    ((dip as i64 * dpi as i64) + 48) as i32 / 96
}

struct ResizeAnim {
    start_h: i32,
    target_h: i32,
    width: i32,
    started: Instant,
    duration_ms: f32,
}

thread_local! {
    static RESIZE_ANIM: RefCell<Option<ResizeAnim>> = const { RefCell::new(None) };
}

fn resize_window_height(hwnd: HWND, height_dip: i32) {
    let w = dpi_scale(hwnd, WINDOW_WIDTH_DIP);
    let target_h = dpi_scale(hwnd, height_dip.clamp(460, 760));
    let mut rc = RECT::default();
    unsafe {
        GetWindowRect(hwnd, &mut rc);
    }
    let cur_h = rc.bottom - rc.top;
    if (cur_h - target_h).abs() <= 1 {
        return;
    }

    // Interruptible smooth ease-out height glide starting from current live height
    RESIZE_ANIM.with(|c| {
        *c.borrow_mut() = Some(ResizeAnim {
            start_h: cur_h,
            target_h,
            width: w,
            started: Instant::now(),
            duration_ms: 210.0,
        });
    });
    unsafe {
        SetTimer(hwnd, RESIZE_TIMER_ID, 12, ptr::null());
    }
}

fn step_resize_anim(hwnd: HWND) {
    let next = RESIZE_ANIM.with(|c| {
        let mut b = c.borrow_mut();
        let Some(ref anim) = *b else {
            return None;
        };
        let elapsed = anim.started.elapsed().as_secs_f32() * 1000.0;
        let t = (elapsed / anim.duration_ms).clamp(0.0, 1.0);
        // Apple-style cubic ease-out
        let eased = 1.0 - (1.0 - t).powi(3);
        let h = anim.start_h + ((anim.target_h - anim.start_h) as f32 * eased).round() as i32;
        let w = anim.width;
        let done = t >= 1.0;
        if done {
            *b = None;
        }
        Some((w, h, done))
    });

    if let Some((w, h, done)) = next {
        let mut rc = RECT::default();
        unsafe {
            GetWindowRect(hwnd, &mut rc);
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                rc.left,
                rc.top,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            if done {
                KillTimer(hwnd, RESIZE_TIMER_ID);
            }
        }
        webview2::resize_bounds();
    } else {
        unsafe {
            KillTimer(hwnd, RESIZE_TIMER_ID);
        }
    }
}

fn handle_web_message(raw: String) {
    let hwnd = MAIN_HWND.load(Ordering::Relaxed) as HWND;
    if hwnd.is_null() {
        return;
    }

    let cmd = backend::json_get_str(&raw, "cmd").unwrap_or_default();
    match cmd.as_str() {
        "close" => unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        },
        "minimize" => unsafe {
            ShowWindow(hwnd, SW_MINIMIZE);
        },
        "drag" => unsafe {
            ReleaseCapture();
            SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION, 0);
        },
        "resize" => {
            if let Some(h) = backend::json_get_i32(&raw, "height") {
                resize_window_height(hwnd, h);
            }
        }
        "scan" => {
            let hwnd_val = hwnd as isize;
            thread::spawn(move || {
                let json = backend::scan_system_json();
                send_js_event(hwnd_val as HWND, json);
                if SMOKE_MODE.load(Ordering::Relaxed) {
                    println!("SMOKE_IPC_SCAN_ROUNDTRIP=OK");
                    SMOKE_OK.store(true, Ordering::Relaxed);
                    thread::sleep(std::time::Duration::from_millis(150));
                    unsafe {
                        PostMessageW(hwnd_val as HWND, WM_APP_SMOKE_DONE, 0, 0);
                    }
                }
            });
        }
        "browse_folder" => {
            let current = backend::json_get_str(&raw, "current").unwrap_or_default();
            if let Some(picked) = backend::browse_for_folder(hwnd, &current) {
                let json = format!(
                    r#"{{"type":"folder","path":"{}"}}"#,
                    backend::json_escape(&picked)
                );
                send_js_event(hwnd, json);
            }
        }
        "open_discord" => {
            let channels = backend::json_get_str_array(&raw, "channels");
            let _ = backend::launch_first_selected_discord(&channels);
        }
        "install" | "update" | "uninstall" => {
            let channels = backend::json_get_str_array(&raw, "channels");
            let auto_start = backend::json_get_bool(&raw, "autoStart").unwrap_or(true);
            let shortcut = backend::json_get_bool(&raw, "shortcut").unwrap_or(true);
            let install_dir = backend::json_get_str(&raw, "installDir")
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(backend::default_install_dir);

            let hwnd_val = hwnd as isize;
            let action = cmd.clone();
            thread::spawn(move || {
                let emit = move |json: String| {
                    send_js_event(hwnd_val as HWND, json);
                };
                match action.as_str() {
                    "install" => {
                        backend::run_install(&channels, auto_start, shortcut, &install_dir, emit)
                    }
                    "update" => {
                        backend::run_update(&channels, auto_start, shortcut, &install_dir, emit)
                    }
                    "uninstall" => backend::run_uninstall(&install_dir, emit),
                    _ => {}
                }
            });
        }
        _ => {}
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    match msg {
        WM_SIZE => {
            webview2::resize_bounds();
            0
        }
        WM_MOVE => {
            webview2::notify_moved();
            0
        }
        WM_TIMER => {
            if wparam == RESIZE_TIMER_ID {
                step_resize_anim(hwnd);
            }
            0
        }
        WM_DPICHANGED => {
            if lparam != 0 {
                let suggested = &*(lparam as *const RECT);
                SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                webview2::resize_bounds();
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_APP_JS_EVENT => {
            if lparam != 0 {
                let json = Box::from_raw(lparam as *mut String);
                let script = format!(
                    "window.__onNativeEvent && window.__onNativeEvent({});",
                    *json
                );
                webview2::eval_js(&script);
            }
            0
        }
        WM_APP_SMOKE_DONE => {
            PostQuitMessage(if SMOKE_OK.load(Ordering::Relaxed) { 0 } else { 1 });
            0
        }
        WM_CLOSE => {
            webview2::shutdown();
            PostQuitMessage(0);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn show_error_box(title: &str, body: &str) {
    let t = to_wide(title);
    let b = to_wide(body);
    unsafe {
        MessageBoxW(ptr::null_mut(), b.as_ptr(), t.as_ptr(), 0x10);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();

    // Diagnostic mode: print real PC scan JSON + WebView2 discovery and exit
    if args.iter().any(|a| a == "--self-test") {
        unsafe {
            AttachConsole(0xFFFF_FFFF);
        }
        let wv2 = webview2::find_embedded_webview_dll()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "NOT_FOUND".to_string());
        println!("WEBVIEW2_DLL={wv2}");
        println!("SCAN_JSON={}", backend::scan_system_json());
        return;
    }

    // Smoke-test mode: boots real Win32 + WebView2 window, verifies controller init, then exits cleanly
    let smoke = args.iter().any(|a| a == "--smoke-test");
    if smoke {
        unsafe {
            AttachConsole(0xFFFF_FFFF);
        }
        SMOKE_MODE.store(true, Ordering::Relaxed);
    }

    unsafe {
        let _ = CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED);
    }

    let hinst = unsafe { GetModuleHandleW(ptr::null()) };
    let class_name = to_wide("LeetcordSetupCeramicWindow");
    let win_title = to_wide("Leetcord Setup");

    let bg_brush = unsafe { CreateSolidBrush(0x00FF_FFFF) }; // #FFFFFF
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: ptr::null_mut(),
        hCursor: unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW as *const u16) },
        hbrBackground: bg_brush,
        lpszMenuName: ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: ptr::null_mut(),
    };

    unsafe {
        RegisterClassExW(&wc);
    }

    let scr_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let scr_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let init_w = WINDOW_WIDTH_DIP;
    let init_h = WINDOW_HEIGHT_CLOSED_DIP;
    let x = ((scr_w - init_w) / 2).max(0);
    let y = ((scr_h - init_h) / 2).max(0);

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name.as_ptr(),
            win_title.as_ptr(),
            WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU | WS_CLIPCHILDREN,
            x,
            y,
            init_w,
            init_h,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null_mut(),
        )
    };

    if hwnd.is_null() {
        show_error_box("Leetcord Setup", "Failed to create installer window.");
        std::process::exit(1);
    }

    MAIN_HWND.store(hwnd as isize, Ordering::Relaxed);

    // Re-scale to exact monitor DPI & re-center
    let scaled_w = dpi_scale(hwnd, WINDOW_WIDTH_DIP);
    let scaled_h = dpi_scale(hwnd, WINDOW_HEIGHT_CLOSED_DIP);
    let cx = ((scr_w - scaled_w) / 2).max(0);
    let cy = ((scr_h - scaled_h) / 2).max(0);
    unsafe {
        SetWindowPos(
            hwnd,
            ptr::null_mut(),
            cx,
            cy,
            scaled_w,
            scaled_h,
            SWP_NOZORDER,
        );

        // Native Windows 11 rounded corners + subtle light border
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let border_col: u32 = 0x00E4_E4E7; // subtle ceramic hairline
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_col as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );

        if !smoke {
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
        }
    }

    let user_data_dir = std::env::temp_dir().join("LeetcordSetup-WebView2");
    let hwnd_val = hwnd as isize;
    if let Err(err) = webview2::init(
        hwnd,
        &user_data_dir,
        UI_HTML,
        handle_web_message,
        move |res| match res {
            Ok(()) => {
                if SMOKE_MODE.load(Ordering::Relaxed) {
                    println!("SMOKE_WEBVIEW2_READY=OK");
                }
            }
            Err(e) => {
                if SMOKE_MODE.load(Ordering::Relaxed) {
                    eprintln!("SMOKE_WEBVIEW2_ERR={e}");
                    SMOKE_OK.store(false, Ordering::Relaxed);
                    unsafe {
                        PostMessageW(hwnd_val as HWND, WM_APP_SMOKE_DONE, 0, 0);
                    }
                } else {
                    show_error_box("Leetcord Setup — WebView2 Error", &e);
                    unsafe {
                        PostMessageW(hwnd_val as HWND, WM_CLOSE, 0, 0);
                    }
                }
            }
        },
    ) {
        if smoke {
            eprintln!("SMOKE_INIT_ERR={err}");
            std::process::exit(1);
        }
        show_error_box("Leetcord Setup", &err);
        std::process::exit(1);
    }

    // Standard Win32 STA message pump
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        webview2::shutdown();
        CoUninitialize();
    }

    if smoke && !SMOKE_OK.load(Ordering::Relaxed) {
        std::process::exit(1);
    }
}
