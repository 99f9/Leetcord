//! Leetcord Native Plugin SDK (ABI v1)
//!
//! Zero external dependencies. Compile your crate as `crate-type = ["cdylib"]` and drop the
//! resulting `.dll` into `%LOCALAPPDATA%\Leetcord\plugins\` (then click **Reload** in
//! **Settings -> Leetcord -> Plugins** — shadow-copy loading lets you recompile while Discord runs).
//!
//! Minimal plugin example:
//! ```rust,ignore
//! use leetcord_sdk::*;
//!
//! static INFO: LeetcordPluginInfo = LeetcordPluginInfo::new(
//!     c"my-plugin",
//!     c"My Plugin",
//!     c"you",
//!     c"1.0.0",
//!     c"Does something awesome inside Discord Phoenix.",
//!     c"Utility",
//! );
//!
//! #[no_mangle]
//! pub extern "C" fn leetcord_plugin_info() -> *const LeetcordPluginInfo {
//!     &INFO
//! }
//!
//! #[no_mangle]
//! pub extern "C" fn leetcord_plugin_init(host: *const LeetcordHostApi) -> i32 {
//!     unsafe { (*host).log_str("My Plugin initialized!"); }
//!     0
//! }
//!
//! #[no_mangle]
//! pub extern "C" fn leetcord_plugin_shutdown() {}
//! ```

use core::ffi::{c_char, CStr};

/// Must match Leetcord's loader ABI version.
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

// Safety: pointers reference `'static` CStr literals in the plugin DLL.
unsafe impl Sync for LeetcordPluginInfo {}

impl LeetcordPluginInfo {
    pub const fn new(
        id: &'static CStr,
        name: &'static CStr,
        author: &'static CStr,
        version: &'static CStr,
        description: &'static CStr,
        category: &'static CStr,
    ) -> Self {
        Self {
            abi_version: LEETCORD_SDK_ABI_VERSION,
            id: id.as_ptr(),
            name: name.as_ptr(),
            author: author.as_ptr(),
            version: version.as_ptr(),
            description: description.as_ptr(),
            category: category.as_ptr(),
        }
    }
}

/// Host API table passed to `leetcord_plugin_init(host)`.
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

impl LeetcordHostApi {
    /// Logs a message to `leetcord.log`.
    pub unsafe fn log_str(&self, msg: &str) {
        let mut buf = [0u8; 512];
        let n = msg.len().min(buf.len() - 1);
        buf[..n].copy_from_slice(&msg.as_bytes()[..n]);
        buf[n] = 0;
        (self.log)(buf.as_ptr() as *const c_char);
    }
}
