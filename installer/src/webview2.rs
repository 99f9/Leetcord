//! Zero-dependency native Rust COM host for Microsoft Edge WebView2.
//!
//! Dynamically locates Microsoft Edge WebView2 Runtime (`EmbeddedBrowserWebView.dll`)
//! from the Windows Registry (with fallback to `WebView2Loader.dll` if present) so
//! `LeetcordSetup.exe` ships as a completely standalone single-file executable.

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

pub type HWND = *mut c_void;
pub type HMODULE = *mut c_void;
pub type HKEY = *mut c_void;
pub type HRESULT = i32;
pub type BOOL = i32;

const S_OK: HRESULT = 0;
const E_NOINTERFACE: HRESULT = -2147467262i32; // 0x80004002
const HKEY_LOCAL_MACHINE: HKEY = 0x8000_0002usize as HKEY;
const HKEY_CURRENT_USER: HKEY = 0x8000_0001usize as HKEY;
const KEY_READ: u32 = 0x20019;
const REG_SZ: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GUID {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

const IID_IUNKNOWN: GUID = GUID {
    data1: 0x0000_0000,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

// 4e8a3389-c9d8-4bd2-b6b5-124fee6cc14d
const IID_ENV_COMPLETED: GUID = GUID {
    data1: 0x4e8a_3389,
    data2: 0xc9d8,
    data3: 0x4bd2,
    data4: [0xb6, 0xb5, 0x12, 0x4f, 0xee, 0x6c, 0xc1, 0x4d],
};

// 6c4819f3-c9b7-4260-8127-c9f5bde7f68c
const IID_CTRL_COMPLETED: GUID = GUID {
    data1: 0x6c48_19f3,
    data2: 0xc9b7,
    data3: 0x4260,
    data4: [0x81, 0x27, 0xc9, 0xf5, 0xbd, 0xe7, 0xf6, 0x8c],
};

// 57213f19-00e6-49fa-8e07-898ea01ecbd2
const IID_MSG_RECEIVED: GUID = GUID {
    data1: 0x5721_3f19,
    data2: 0x00e6,
    data3: 0x49fa,
    data4: [0x8e, 0x07, 0x89, 0x8e, 0xa0, 0x1e, 0xcb, 0xd2],
};

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(lpLibFileName: *const u16) -> HMODULE;
    fn GetProcAddress(hModule: HMODULE, lpProcName: *const u8) -> *const c_void;
}

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemFree(pv: *mut c_void);
}

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        hKey: HKEY,
        lpSubKey: *const u16,
        ulOptions: u32,
        samDesired: u32,
        phkResult: *mut HKEY,
    ) -> i32;
    fn RegQueryValueExW(
        hKey: HKEY,
        lpValueName: *const u16,
        lpReserved: *mut u32,
        lpType: *mut u32,
        lpData: *mut u8,
        lpcbData: *mut u32,
    ) -> i32;
    fn RegCloseKey(hKey: HKEY) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn GetClientRect(hWnd: HWND, lpRect: *mut RECT) -> BOOL;
}

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(p, len);
    String::from_utf16_lossy(slice)
}

/* =========================================================================
   COM INTERFACE VTABLE HELPERS (indices verified from official WebView2.h)
   ========================================================================= */

#[inline]
unsafe fn vtbl_fn<T: Copy>(obj: *mut c_void, index: usize) -> T {
    let vtbl = *(obj as *const *const *const c_void);
    let slot = *vtbl.add(index);
    std::mem::transmute_copy(&slot)
}

unsafe fn com_addref(obj: *mut c_void) {
    if !obj.is_null() {
        let f: extern "system" fn(*mut c_void) -> u32 = vtbl_fn(obj, 1);
        f(obj);
    }
}

unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: extern "system" fn(*mut c_void) -> u32 = vtbl_fn(obj, 2);
        f(obj);
    }
}

// ICoreWebView2Environment::CreateCoreWebView2Controller [3]
unsafe fn env_create_controller(
    env: *mut c_void,
    hwnd: HWND,
    handler: *mut c_void,
) -> HRESULT {
    let f: extern "system" fn(*mut c_void, HWND, *mut c_void) -> HRESULT = vtbl_fn(env, 3);
    f(env, hwnd, handler)
}

// ICoreWebView2Controller
unsafe fn ctrl_put_visible(ctrl: *mut c_void, visible: BOOL) -> HRESULT {
    let f: extern "system" fn(*mut c_void, BOOL) -> HRESULT = vtbl_fn(ctrl, 4);
    f(ctrl, visible)
}

unsafe fn ctrl_put_bounds(ctrl: *mut c_void, bounds: RECT) -> HRESULT {
    let f: extern "system" fn(*mut c_void, RECT) -> HRESULT = vtbl_fn(ctrl, 6);
    f(ctrl, bounds)
}

unsafe fn ctrl_notify_pos_changed(ctrl: *mut c_void) -> HRESULT {
    let f: extern "system" fn(*mut c_void) -> HRESULT = vtbl_fn(ctrl, 23);
    f(ctrl)
}

unsafe fn ctrl_close(ctrl: *mut c_void) -> HRESULT {
    let f: extern "system" fn(*mut c_void) -> HRESULT = vtbl_fn(ctrl, 24);
    f(ctrl)
}

unsafe fn ctrl_get_webview(ctrl: *mut c_void) -> Option<*mut c_void> {
    let f: extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vtbl_fn(ctrl, 25);
    let mut out = ptr::null_mut();
    if f(ctrl, &mut out) == S_OK && !out.is_null() {
        Some(out)
    } else {
        None
    }
}

// ICoreWebView2
unsafe fn wv_get_settings(wv: *mut c_void) -> Option<*mut c_void> {
    let f: extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vtbl_fn(wv, 3);
    let mut out = ptr::null_mut();
    if f(wv, &mut out) == S_OK && !out.is_null() {
        Some(out)
    } else {
        None
    }
}

unsafe fn wv_navigate_to_string(wv: *mut c_void, html: &str) -> HRESULT {
    let f: extern "system" fn(*mut c_void, *const u16) -> HRESULT = vtbl_fn(wv, 6);
    let wide = to_wide(html);
    f(wv, wide.as_ptr())
}

unsafe fn wv_execute_script(wv: *mut c_void, js: &str) -> HRESULT {
    let f: extern "system" fn(*mut c_void, *const u16, *mut c_void) -> HRESULT = vtbl_fn(wv, 29);
    let wide = to_wide(js);
    f(wv, wide.as_ptr(), ptr::null_mut())
}

unsafe fn wv_add_web_message_received(wv: *mut c_void, handler: *mut c_void) -> HRESULT {
    let f: extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> HRESULT = vtbl_fn(wv, 34);
    let mut token: i64 = 0;
    f(wv, handler, &mut token)
}

// ICoreWebView2Settings
unsafe fn settings_put_bool(settings: *mut c_void, index: usize, val: BOOL) {
    let f: extern "system" fn(*mut c_void, BOOL) -> HRESULT = vtbl_fn(settings, index);
    let _ = f(settings, val);
}

// ICoreWebView2WebMessageReceivedEventArgs::TryGetWebMessageAsString [5]
unsafe fn msg_args_try_get_string(args: *mut c_void) -> Option<String> {
    let f: extern "system" fn(*mut c_void, *mut *mut u16) -> HRESULT = vtbl_fn(args, 5);
    let mut raw: *mut u16 = ptr::null_mut();
    if f(args, &mut raw) == S_OK && !raw.is_null() {
        let s = from_wide_ptr(raw);
        CoTaskMemFree(raw as *mut c_void);
        Some(s)
    } else {
        None
    }
}

/* =========================================================================
   THREAD-LOCAL UI-THREAD WEBVIEW HOST STATE
   ========================================================================= */

struct HostState {
    hwnd: HWND,
    html: String,
    controller: *mut c_void,
    webview: *mut c_void,
    on_message: Box<dyn Fn(String)>,
    on_ready: Box<dyn Fn(Result<(), String>)>,
}

thread_local! {
    static HOST: RefCell<Option<HostState>> = const { RefCell::new(None) };
}

pub fn resize_bounds() {
    HOST.with(|cell| {
        if let Some(ref st) = *cell.borrow() {
            if !st.controller.is_null() {
                unsafe {
                    let mut rc = RECT::default();
                    GetClientRect(st.hwnd, &mut rc);
                    let _ = ctrl_put_bounds(st.controller, rc);
                }
            }
        }
    });
}

pub fn notify_moved() {
    HOST.with(|cell| {
        if let Some(ref st) = *cell.borrow() {
            if !st.controller.is_null() {
                unsafe {
                    let _ = ctrl_notify_pos_changed(st.controller);
                }
            }
        }
    });
}

pub fn eval_js(script: &str) {
    HOST.with(|cell| {
        if let Some(ref st) = *cell.borrow() {
            if !st.webview.is_null() {
                unsafe {
                    let _ = wv_execute_script(st.webview, script);
                }
            }
        }
    });
}

pub fn shutdown() {
    HOST.with(|cell| {
        if let Some(st) = cell.borrow_mut().take() {
            unsafe {
                if !st.webview.is_null() {
                    com_release(st.webview);
                }
                if !st.controller.is_null() {
                    let _ = ctrl_close(st.controller);
                    com_release(st.controller);
                }
            }
        }
    });
}

/* =========================================================================
   COM CALLBACK HANDLERS (HEAP-BOXED WITH REFERENCE COUNTING)
   ========================================================================= */

#[repr(C)]
struct ComHandlerVtbl {
    query_interface: extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: extern "system" fn(*mut c_void) -> u32,
    release: extern "system" fn(*mut c_void) -> u32,
    invoke: *const c_void,
}

unsafe impl Sync for ComHandlerVtbl {}

#[repr(C)]
struct ComHandler {
    vtbl: *const ComHandlerVtbl,
    refs: AtomicU32,
    iid: GUID,
}

extern "system" fn handler_qi(this: *mut c_void, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() || riid.is_null() {
        return E_NOINTERFACE;
    }
    unsafe {
        let obj = &*(this as *const ComHandler);
        let target = *riid;
        if target == IID_IUNKNOWN || target == obj.iid {
            *ppv = this;
            handler_addref(this);
            S_OK
        } else {
            *ppv = ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

extern "system" fn handler_addref(this: *mut c_void) -> u32 {
    unsafe {
        let obj = &*(this as *const ComHandler);
        obj.refs.fetch_add(1, Ordering::Relaxed) + 1
    }
}

extern "system" fn handler_release(this: *mut c_void) -> u32 {
    unsafe {
        let obj = &*(this as *const ComHandler);
        let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this as *mut ComHandler));
            0
        } else {
            prev - 1
        }
    }
}

fn make_handler(vtbl: &'static ComHandlerVtbl, iid: GUID) -> *mut c_void {
    Box::into_raw(Box::new(ComHandler {
        vtbl: vtbl as *const ComHandlerVtbl,
        refs: AtomicU32::new(1),
        iid,
    })) as *mut c_void
}

// 1. Environment Completed
extern "system" fn env_invoke(_this: *mut c_void, hr: HRESULT, env: *mut c_void) -> HRESULT {
    if hr != S_OK || env.is_null() {
        let msg = format!("WebView2 environment init failed (HRESULT 0x{:08X})", hr as u32);
        HOST.with(|c| {
            if let Some(ref st) = *c.borrow() {
                (st.on_ready)(Err(msg.clone()));
            }
        });
        return S_OK;
    }

    let hwnd = HOST.with(|c| c.borrow().as_ref().map(|s| s.hwnd).unwrap_or(ptr::null_mut()));
    if hwnd.is_null() {
        return S_OK;
    }

    let ctrl_handler = make_handler(&CTRL_VTBL, IID_CTRL_COMPLETED);
    unsafe {
        let chr = env_create_controller(env, hwnd, ctrl_handler);
        handler_release(ctrl_handler);
        if chr != S_OK {
            let msg = format!("CreateCoreWebView2Controller failed (HRESULT 0x{:08X})", chr as u32);
            HOST.with(|c| {
                if let Some(ref st) = *c.borrow() {
                    (st.on_ready)(Err(msg.clone()));
                }
            });
        }
    }
    S_OK
}

static ENV_VTBL: ComHandlerVtbl = ComHandlerVtbl {
    query_interface: handler_qi,
    add_ref: handler_addref,
    release: handler_release,
    invoke: env_invoke as *const c_void,
};

// 2. Controller Completed
extern "system" fn ctrl_invoke(_this: *mut c_void, hr: HRESULT, controller: *mut c_void) -> HRESULT {
    if hr != S_OK || controller.is_null() {
        let msg = format!("WebView2 controller creation failed (HRESULT 0x{:08X})", hr as u32);
        HOST.with(|c| {
            if let Some(ref st) = *c.borrow() {
                (st.on_ready)(Err(msg.clone()));
            }
        });
        return S_OK;
    }

    unsafe {
        com_addref(controller);
        let Some(wv) = ctrl_get_webview(controller) else {
            com_release(controller);
            HOST.with(|c| {
                if let Some(ref st) = *c.borrow() {
                    (st.on_ready)(Err("get_CoreWebView2 returned null".into()));
                }
            });
            return S_OK;
        };

        // Lock down browser chrome so it behaves 100% as a native desktop app
        if let Some(settings) = wv_get_settings(wv) {
            settings_put_bool(settings, 4, 1);  // IsScriptEnabled = true
            settings_put_bool(settings, 6, 1);  // IsWebMessageEnabled = true
            settings_put_bool(settings, 10, 0); // IsStatusBarEnabled = false
            settings_put_bool(settings, 12, 0); // AreDevToolsEnabled = false
            settings_put_bool(settings, 14, 0); // AreDefaultContextMenusEnabled = false
            settings_put_bool(settings, 18, 0); // IsZoomControlEnabled = false
            com_release(settings);
        }

        let msg_handler = make_handler(&MSG_VTBL, IID_MSG_RECEIVED);
        let _ = wv_add_web_message_received(wv, msg_handler);
        handler_release(msg_handler);

        let (hwnd, html) = HOST.with(|c| {
            let mut b = c.borrow_mut();
            if let Some(ref mut st) = *b {
                st.controller = controller;
                st.webview = wv;
                (st.hwnd, st.html.clone())
            } else {
                (ptr::null_mut(), String::new())
            }
        });

        let mut rc = RECT::default();
        GetClientRect(hwnd, &mut rc);
        let _ = ctrl_put_bounds(controller, rc);
        let _ = ctrl_put_visible(controller, 1);
        let _ = wv_navigate_to_string(wv, &html);

        HOST.with(|c| {
            if let Some(ref st) = *c.borrow() {
                (st.on_ready)(Ok(()));
            }
        });
    }
    S_OK
}

static CTRL_VTBL: ComHandlerVtbl = ComHandlerVtbl {
    query_interface: handler_qi,
    add_ref: handler_addref,
    release: handler_release,
    invoke: ctrl_invoke as *const c_void,
};

// 3. WebMessageReceived
extern "system" fn msg_invoke(_this: *mut c_void, _sender: *mut c_void, args: *mut c_void) -> HRESULT {
    if args.is_null() {
        return S_OK;
    }
    unsafe {
        if let Some(msg) = msg_args_try_get_string(args) {
            HOST.with(|c| {
                if let Some(ref st) = *c.borrow() {
                    (st.on_message)(msg.clone());
                }
            });
        }
    }
    S_OK
}

static MSG_VTBL: ComHandlerVtbl = ComHandlerVtbl {
    query_interface: handler_qi,
    add_ref: handler_addref,
    release: handler_release,
    invoke: msg_invoke as *const c_void,
};

/* =========================================================================
   WEBVIEW2 RUNTIME DISCOVERY & BOOTSTRAP
   ========================================================================= */

fn read_reg_sz(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let sub_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    let mut hkey: HKEY = ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let mut rtype: u32 = 0;
        let mut size: u32 = 0;
        let rc = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            ptr::null_mut(),
            &mut rtype,
            ptr::null_mut(),
            &mut size,
        );
        if rc != 0 || rtype != REG_SZ || size < 2 {
            RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (size as usize) / 2 + 1];
        let rc2 = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            ptr::null_mut(),
            &mut rtype,
            buf.as_mut_ptr() as *mut u8,
            &mut size,
        );
        RegCloseKey(hkey);
        if rc2 != 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

pub fn find_embedded_webview_dll() -> Option<PathBuf> {
    let reg_candidates = [
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ),
        (
            HKEY_CURRENT_USER,
            r"Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ),
    ];

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(pf86) = std::env::var("ProgramFiles(x86)") {
        roots.push(PathBuf::from(pf86).join(r"Microsoft\EdgeWebView\Application"));
    }
    if let Ok(pf) = std::env::var("ProgramFiles") {
        roots.push(PathBuf::from(pf).join(r"Microsoft\EdgeWebView\Application"));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join(r"Microsoft\EdgeWebView\Application"));
    }

    // 1. Exact version from EdgeUpdate registry
    for (hive, subkey) in reg_candidates {
        if let Some(pv) = read_reg_sz(hive, subkey, "pv") {
            let ver = pv.trim();
            if !ver.is_empty() && ver != "0.0.0.0" {
                for root in &roots {
                    let dll = root.join(ver).join(r"EBWebView\x64\EmbeddedBrowserWebView.dll");
                    if dll.is_file() {
                        return Some(dll);
                    }
                }
            }
        }
    }

    // 2. Fallback: scan installed version directories directly
    for root in &roots {
        if let Ok(rd) = std::fs::read_dir(root) {
            let mut dirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            dirs.reverse();
            for d in dirs {
                let dll = d.join(r"EBWebView\x64\EmbeddedBrowserWebView.dll");
                if dll.is_file() {
                    return Some(dll);
                }
            }
        }
    }

    None
}

type CreateEnvInternalFn = unsafe extern "system" fn(
    check_edge: BOOL,
    runtime_type: i32,
    user_data_folder: *const u16,
    options: *mut c_void,
    handler: *mut c_void,
) -> HRESULT;

pub fn init(
    hwnd: HWND,
    user_data_dir: &Path,
    html: &str,
    on_message: impl Fn(String) + 'static,
    on_ready: impl Fn(Result<(), String>) + 'static,
) -> Result<(), String> {
    let _ = std::fs::create_dir_all(user_data_dir);

    let dll_path = find_embedded_webview_dll().ok_or_else(|| {
        "Microsoft Edge WebView2 Runtime is not installed on this PC. Install it from microsoft.com/edge/webview2.".to_string()
    })?;

    HOST.with(|c| {
        *c.borrow_mut() = Some(HostState {
            hwnd,
            html: html.to_string(),
            controller: ptr::null_mut(),
            webview: ptr::null_mut(),
            on_message: Box::new(on_message),
            on_ready: Box::new(on_ready),
        });
    });

    let dll_w = to_wide(&dll_path.to_string_lossy());
    let hmod = unsafe { LoadLibraryW(dll_w.as_ptr()) };
    if hmod.is_null() {
        return Err(format!("Failed to load {}", dll_path.display()));
    }

    let proc = unsafe {
        GetProcAddress(
            hmod,
            b"CreateWebViewEnvironmentWithOptionsInternal\0".as_ptr(),
        )
    };
    if proc.is_null() {
        return Err("CreateWebViewEnvironmentWithOptionsInternal export not found".into());
    }

    let create_fn: CreateEnvInternalFn = unsafe { std::mem::transmute(proc) };
    let ud_w = to_wide(&user_data_dir.to_string_lossy());
    let env_handler = make_handler(&ENV_VTBL, IID_ENV_COMPLETED);

    let hr = unsafe { create_fn(1, 0, ud_w.as_ptr(), ptr::null_mut(), env_handler) };
    handler_release(env_handler);

    if hr != S_OK {
        return Err(format!(
            "CreateWebViewEnvironmentWithOptionsInternal failed (HRESULT 0x{:08X})",
            hr as u32
        ));
    }

    Ok(())
}
