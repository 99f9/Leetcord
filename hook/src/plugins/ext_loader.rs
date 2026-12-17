//! Dynamic External Native DLL Plugin Loader (`<install_dir>\plugins\*.dll`).
//!
//! Uses shadow-copy loading (`plugins\.loaded\<name>_<gen>.dll`) so plugin authors can
//! recompile and overwrite `.dll` files in `plugins\` while Discord Phoenix is running
//! and click **Reload** inside Leetcord Settings with zero file-lock errors.

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::config;
use crate::detour;

pub const LEETCORD_SDK_ABI_VERSION: u32 = 1;

#[repr(C)]
pub struct LeetcordPluginInfo {
    pub abi_version: u32,
    pub id: *const c_char,
    pub name: *const c_char,
    pub author: *const c_char,
    pub version: *const c_char,
    pub description: *const c_char,
    pub category: *const c_char,
}

#[repr(C)]
pub struct LeetcordHostApi {
    pub abi_version: u32,
    pub leetcord_version: *const c_char,
    pub discord_base: usize,
    pub discord_pid: u32,
    pub log: extern "C" fn(msg: *const c_char),
    pub config_get: extern "C" fn(key: *const c_char, out_buf: *mut u8, out_cap: usize) -> usize,
    pub config_set: extern "C" fn(key: *const c_char, val: *const c_char) -> i32,
    pub install_hook:
        extern "C" fn(target_va: usize, detour_va: usize, out_trampoline: *mut usize) -> i32,
    pub notify_ui: extern "C" fn(),
}

type FnPluginInfo = unsafe extern "C" fn() -> *const LeetcordPluginInfo;
type FnPluginInit = unsafe extern "C" fn(host: *const LeetcordHostApi) -> i32;
type FnPluginShutdown = unsafe extern "C" fn();

#[derive(Clone, Debug)]
pub struct LoadedExternalPlugin {
    pub id: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    pub category: String,
    pub filename: String,
    pub loaded: bool,
    pub error: Option<String>,
}

struct LiveExternalHandle {
    info: LoadedExternalPlugin,
    hmodule: usize,
    shutdown_fn: Option<FnPluginShutdown>,
}

static DISCORD_BASE: AtomicUsize = AtomicUsize::new(0);
static LOAD_GEN: AtomicU32 = AtomicU32::new(1);
static PLUGINS: OnceLock<Mutex<Vec<LiveExternalHandle>>> = OnceLock::new();
static EXT_KV: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

const LEETCORD_VER_CSTR: &[u8] = concat!(env!("CARGO_PKG_VERSION"), "\0").as_bytes();

fn plugins_lock() -> &'static Mutex<Vec<LiveExternalHandle>> {
    PLUGINS.get_or_init(|| Mutex::new(Vec::new()))
}

fn kv_lock() -> &'static Mutex<HashMap<String, String>> {
    EXT_KV.get_or_init(|| Mutex::new(load_ext_kv()))
}

pub fn plugins_dir() -> PathBuf {
    let base = config::config_path()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("plugins")
}

fn ext_kv_path() -> PathBuf {
    plugins_dir().join("external_config.ini")
}

fn load_ext_kv() -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Ok(raw) = fs::read_to_string(ext_kv_path()) {
        for line in raw.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let k = k.trim();
                if !k.is_empty() {
                    map.insert(k.to_string(), v.trim().to_string());
                }
            }
        }
    }
    map
}

fn save_ext_kv(map: &HashMap<String, String>) {
    let _ = fs::create_dir_all(plugins_dir());
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    let mut out = String::from("# Leetcord External Plugin Config\n");
    for k in keys {
        if let Some(v) = map.get(k) {
            out.push_str(&format!("{k}={}\n", v.replace(['\r', '\n'], "")));
        }
    }
    let _ = fs::write(ext_kv_path(), out);
}

// ============================================================================
// C-ABI Host Callbacks
// ============================================================================

extern "C" fn host_log(msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    if let Ok(s) = unsafe { CStr::from_ptr(msg) }.to_str() {
        crate::log_line(&format!("[ext_plugin] {s}"));
    }
}

extern "C" fn host_config_get(key: *const c_char, out_buf: *mut u8, out_cap: usize) -> usize {
    if key.is_null() || out_buf.is_null() || out_cap == 0 {
        return 0;
    }
    let Ok(k) = unsafe { CStr::from_ptr(key) }.to_str() else {
        return 0;
    };
    let val = kv_lock()
        .lock()
        .ok()
        .and_then(|m| m.get(k).cloned())
        .unwrap_or_default();
    let bytes = val.as_bytes();
    let n = bytes.len().min(out_cap - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, n);
        *out_buf.add(n) = 0;
    }
    n
}

extern "C" fn host_config_set(key: *const c_char, val: *const c_char) -> i32 {
    if key.is_null() || val.is_null() {
        return -1;
    }
    let (Ok(k), Ok(v)) = (unsafe { CStr::from_ptr(key) }.to_str(), unsafe { CStr::from_ptr(val) }.to_str()) else {
        return -1;
    };
    if let Ok(mut m) = kv_lock().lock() {
        m.insert(k.to_string(), v.to_string());
        save_ext_kv(&m);
        0
    } else {
        -1
    }
}

extern "C" fn host_install_hook(
    target_va: usize,
    detour_va: usize,
    out_trampoline: *mut usize,
) -> i32 {
    if target_va == 0 || detour_va == 0 || out_trampoline.is_null() {
        return -1;
    }
    match unsafe { detour::install_hook(target_va, detour_va) } {
        Ok(h) => {
            unsafe { *out_trampoline = h.trampoline };
            0
        }
        Err(e) => {
            crate::log_line(&format!("[ext_plugin] host_install_hook(0x{target_va:x}) failed: {e}"));
            -2
        }
    }
}

extern "C" fn host_notify_ui() {
    unsafe {
        crate::gpui::notify_user_settings_from_main_thread();
    }
}

fn build_host_api() -> LeetcordHostApi {
    LeetcordHostApi {
        abi_version: LEETCORD_SDK_ABI_VERSION,
        leetcord_version: LEETCORD_VER_CSTR.as_ptr() as *const c_char,
        discord_base: DISCORD_BASE.load(Ordering::Acquire),
        discord_pid: crate::current_pid(),
        log: host_log,
        config_get: host_config_get,
        config_set: host_config_set,
        install_hook: host_install_hook,
        notify_ui: host_notify_ui,
    }
}

unsafe fn read_cstr(ptr: *const c_char, fallback: &str) -> String {
    if ptr.is_null() {
        return fallback.to_string();
    }
    CStr::from_ptr(ptr)
        .to_str()
        .map(|s| s.to_string())
        .unwrap_or_else(|_| fallback.to_string())
}

// ============================================================================
// Public Loader Lifecycle (Init, Shadow-Copy Load, Hot-Reload, Unload)
// ============================================================================

pub fn init(discord_base: usize) {
    DISCORD_BASE.store(discord_base, Ordering::Release);
    let dir = plugins_dir();
    let _ = fs::create_dir_all(&dir);
    // Clean stale shadow-copied DLLs from previous runs
    let shadow_dir = dir.join(".loaded");
    if shadow_dir.exists() {
        let _ = fs::remove_dir_all(&shadow_dir);
    }
    if config::get().external_plugins_enabled {
        let _ = reload_all();
    }
}

pub fn unload_all() {
    let Ok(mut list) = plugins_lock().lock() else {
        return;
    };
    for h in list.drain(..) {
        if let Some(shutdown) = h.shutdown_fn {
            unsafe { shutdown() };
        }
        if h.hmodule != 0 {
            unsafe { FreeLibrary(h.hmodule as *mut c_void) };
        }
    }
}

pub fn unload_by_index(idx: usize) -> Option<String> {
    let Ok(mut list) = plugins_lock().lock() else {
        return None;
    };
    if idx >= list.len() {
        return None;
    }
    let h = list.remove(idx);
    if let Some(shutdown) = h.shutdown_fn {
        unsafe { shutdown() };
    }
    if h.hmodule != 0 {
        unsafe { FreeLibrary(h.hmodule as *mut c_void) };
    }
    Some(h.info.name)
}

pub fn reload_all() -> (usize, usize) {
    unload_all();
    if !config::get().external_plugins_enabled {
        return (0, 0);
    }

    let dir = plugins_dir();
    let _ = fs::create_dir_all(&dir);
    let shadow_dir = dir.join(".loaded");
    let _ = fs::create_dir_all(&shadow_dir);

    let gen = LOAD_GEN.fetch_add(1, Ordering::AcqRel);
    let mut dll_paths: Vec<PathBuf> = fs::read_dir(&dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("dll"))
        })
        .collect();
    dll_paths.sort();

    let host_api = Box::new(build_host_api());
    let host_ptr: *const LeetcordHostApi = Box::into_raw(host_api);
    let mut loaded_ok = 0usize;
    let mut failed = 0usize;
    let mut results = Vec::new();

    for path in dll_paths {
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("plugin.dll")
            .to_string();
        let stem = path
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or("plugin");
        let shadow_path = shadow_dir.join(format!("{stem}_{gen}.dll"));
        if let Err(e) = fs::copy(&path, &shadow_path) {
            failed += 1;
            results.push(LiveExternalHandle {
                info: LoadedExternalPlugin {
                    id: stem.to_string(),
                    name: stem.to_string(),
                    author: "External".into(),
                    version: "?".into(),
                    description: "Shadow-copy failed".into(),
                    category: "External".into(),
                    filename,
                    loaded: false,
                    error: Some(format!("copy error: {e}")),
                },
                hmodule: 0,
                shutdown_fn: None,
            });
            continue;
        }

        let handle = load_single_shadow_dll(&shadow_path, &filename, stem, host_ptr);
        if handle.info.loaded {
            loaded_ok += 1;
        } else {
            failed += 1;
        }
        results.push(handle);
    }

    if let Ok(mut list) = plugins_lock().lock() {
        *list = results;
    }
    if loaded_ok > 0 || failed > 0 {
        crate::log_line(&format!(
            "[ext_loader] Scanned {}: loaded={loaded_ok}, failed={failed}",
            dir.display()
        ));
    }
    (loaded_ok, failed)
}

fn load_single_shadow_dll(
    shadow_path: &Path,
    filename: &str,
    stem: &str,
    host_ptr: *const LeetcordHostApi,
) -> LiveExternalHandle {
    let mut wide: Vec<u16> = shadow_path.to_string_lossy().encode_utf16().collect();
    wide.push(0);
    let hmod = unsafe { LoadLibraryW(wide.as_ptr()) };
    if hmod.is_null() {
        return LiveExternalHandle {
            info: LoadedExternalPlugin {
                id: stem.to_string(),
                name: stem.to_string(),
                author: "External".into(),
                version: "?".into(),
                description: "LoadLibraryW failed".into(),
                category: "External".into(),
                filename: filename.to_string(),
                loaded: false,
                error: Some("LoadLibraryW returned NULL".into()),
            },
            hmodule: 0,
            shutdown_fn: None,
        };
    }

    let info_sym = unsafe { GetProcAddress(hmod, b"leetcord_plugin_info\0".as_ptr()) };
    let init_sym = unsafe { GetProcAddress(hmod, b"leetcord_plugin_init\0".as_ptr()) };
    let shut_sym = unsafe { GetProcAddress(hmod, b"leetcord_plugin_shutdown\0".as_ptr()) };

    if info_sym.is_null() || init_sym.is_null() {
        unsafe { FreeLibrary(hmod) };
        return LiveExternalHandle {
            info: LoadedExternalPlugin {
                id: stem.to_string(),
                name: stem.to_string(),
                author: "External".into(),
                version: "?".into(),
                description: "Missing leetcord_plugin_info / leetcord_plugin_init exports".into(),
                category: "External".into(),
                filename: filename.to_string(),
                loaded: false,
                error: Some("Missing SDK exports".into()),
            },
            hmodule: 0,
            shutdown_fn: None,
        };
    }

    let info_fn: FnPluginInfo = unsafe { std::mem::transmute(info_sym) };
    let init_fn: FnPluginInit = unsafe { std::mem::transmute(init_sym) };
    let shutdown_fn: Option<FnPluginShutdown> = if shut_sym.is_null() {
        None
    } else {
        Some(unsafe { std::mem::transmute(shut_sym) })
    };

    let info_ptr = unsafe { info_fn() };
    if info_ptr.is_null() {
        unsafe { FreeLibrary(hmod) };
        return LiveExternalHandle {
            info: LoadedExternalPlugin {
                id: stem.to_string(),
                name: stem.to_string(),
                author: "External".into(),
                version: "?".into(),
                description: "leetcord_plugin_info returned NULL".into(),
                category: "External".into(),
                filename: filename.to_string(),
                loaded: false,
                error: Some("Null plugin info".into()),
            },
            hmodule: 0,
            shutdown_fn: None,
        };
    }

    let raw = unsafe { &*info_ptr };
    if raw.abi_version != LEETCORD_SDK_ABI_VERSION {
        let got = raw.abi_version;
        unsafe { FreeLibrary(hmod) };
        return LiveExternalHandle {
            info: LoadedExternalPlugin {
                id: stem.to_string(),
                name: stem.to_string(),
                author: "External".into(),
                version: "?".into(),
                description: format!("ABI mismatch (got v{got}, expected v{LEETCORD_SDK_ABI_VERSION})"),
                category: "External".into(),
                filename: filename.to_string(),
                loaded: false,
                error: Some(format!("ABI v{got} unsupported")),
            },
            hmodule: 0,
            shutdown_fn: None,
        };
    }

    let id = unsafe { read_cstr(raw.id, stem) };
    let name = unsafe { read_cstr(raw.name, stem) };
    let author = unsafe { read_cstr(raw.author, "External") };
    let version = unsafe { read_cstr(raw.version, "1.0.0") };
    let description = unsafe { read_cstr(raw.description, "External native DLL plugin.") };
    let category = unsafe { read_cstr(raw.category, "External") };

    let rc = unsafe { init_fn(host_ptr) };
    if rc != 0 {
        if let Some(sh) = shutdown_fn {
            unsafe { sh() };
        }
        unsafe { FreeLibrary(hmod) };
        return LiveExternalHandle {
            info: LoadedExternalPlugin {
                id,
                name,
                author,
                version,
                description,
                category,
                filename: filename.to_string(),
                loaded: false,
                error: Some(format!("init returned {rc}")),
            },
            hmodule: 0,
            shutdown_fn: None,
        };
    }

    crate::log_line(&format!(
        "[ext_loader] Loaded external plugin '{}' v{} by {} ({})",
        name, version, author, filename
    ));
    LiveExternalHandle {
        info: LoadedExternalPlugin {
            id,
            name,
            author,
            version,
            description,
            category,
            filename: filename.to_string(),
            loaded: true,
            error: None,
        },
        hmodule: hmod as usize,
        shutdown_fn,
    }
}

pub fn list_loaded() -> Vec<LoadedExternalPlugin> {
    plugins_lock()
        .lock()
        .map(|l| l.iter().map(|h| h.info.clone()).collect())
        .unwrap_or_default()
}

pub fn loaded_count() -> usize {
    plugins_lock()
        .lock()
        .map(|l| l.iter().filter(|h| h.info.loaded).count())
        .unwrap_or(0)
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, proc_name: *const u8) -> *const c_void;
    fn FreeLibrary(module: *mut c_void) -> i32;
}
