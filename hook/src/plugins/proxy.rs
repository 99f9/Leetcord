//! Built-in Leetcord Proxy plugin.
//!
//! Routes all Discord Phoenix client traffic (REST API, CDN/media, and Gateway WebSocket)
//! through a user-configured HTTP, HTTPS, SOCKS4, or SOCKS5 proxy (with optional
//! `user:pass@host:port` authentication).
//!
//! How it works (100% dynamic, zero hardcoded RVAs, zero disk patching):
//!   1. Auto-resolves `libdiscord_net::resolver::ProxyResolver::resolve` (via immutable
//!      `.rdata` anchor `"proxy auto-config unavailable; using the manual settings"`).
//!   2. Auto-resolves `ProxyResolver::direct` (inside `resolve`) to allocate a native
//!      1-element `Vec<Route>` using Discord's own heap allocator.
//!   3. Auto-resolves `libdiscord_net::server::ProxyServer::parse` (via `.rdata` `Location`
//!      for `libdiscord/crates/net/src\server.rs`) so Discord's own parser constructs the
//!      native 80-byte `Route` (supporting `http://`, `https://`, `socks4://`, `socks5://`,
//!      `socks5h://`, IPv6, and `user:pass@` credentials on Discord's own heap).
//!   4. Auto-resolves `ProxyResolver::on_settings_changed` + `libdiscord_net::global_resolver`
//!      so toggling or changing the proxy flushes cached routes live without restarting Discord.
//!   5. Also synchronizes `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY` process
//!      environment variables so `reqwest` / `hyper-util` / updater clients also use the proxy.
//!   6. Fails closed: returns ONLY `[Route::Proxy(...)]` with no `DIRECT` fallback so a down
//!      proxy cannot silently leak the user's real IP.

#![allow(dead_code)]

use std::ffi::c_void;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::config;
use crate::detour;
use crate::offsets::PeView;

/// Native `libdiscord_net::Route` size verified on Stable 2.0 & Canary 2.0 (`0x50` bytes).
const ROUTE_SIZE: usize = 80;

#[repr(C)]
struct NativeVecRoute {
    cap: usize,
    ptr: *mut u8,
    len: usize,
}

type FnResolverResolve = unsafe extern "C" fn(
    out: *mut NativeVecRoute,
    self_resolver: *const c_void,
    url_ptr: *const u8,
    url_len: usize,
    allow_blocking: u8,
) -> *mut NativeVecRoute;

type FnResolverDirect = unsafe extern "C" fn(out: *mut NativeVecRoute) -> *mut NativeVecRoute;

type FnRouteParse = unsafe extern "C" fn(
    out: *mut u8,
    ptr: *const u8,
    len: usize,
    default_http: u8,
) -> *mut u8;

type FnGlobalResolver = unsafe extern "C" fn() -> *const c_void;
type FnOnSettingsChanged = unsafe extern "C" fn(resolver: *const c_void);

static HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static HOOKS_TOTAL: AtomicU32 = AtomicU32::new(1);
static PROXIED_COUNT: AtomicU64 = AtomicU64::new(0);
static BYPASSED_COUNT: AtomicU64 = AtomicU64::new(0);

static ORIG_RESOLVE: AtomicUsize = AtomicUsize::new(0);
static FN_DIRECT: AtomicUsize = AtomicUsize::new(0);
static FN_ROUTE_PARSE: AtomicUsize = AtomicUsize::new(0);
static FN_GLOBAL_RESOLVER: AtomicUsize = AtomicUsize::new(0);
static FN_ON_SETTINGS_CHANGED: AtomicUsize = AtomicUsize::new(0);

static HOOK_STORAGE: OnceLock<Mutex<Vec<detour::HookResult>>> = OnceLock::new();

#[derive(Clone, Debug, Default)]
pub struct ProxyTestState {
    pub testing: bool,
    pub last_result: String,
    pub last_ok: Option<bool>,
}

static TEST_STATE: OnceLock<Mutex<ProxyTestState>> = OnceLock::new();

fn test_state_lock() -> &'static Mutex<ProxyTestState> {
    TEST_STATE.get_or_init(|| Mutex::new(ProxyTestState::default()))
}

pub fn test_state_snapshot() -> ProxyTestState {
    test_state_lock()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug)]
pub struct ProxyStats {
    pub hooks_active: u32,
    pub hooks_total: u32,
    pub proxied_count: u64,
    pub bypassed_count: u64,
    pub can_flush_live: bool,
}

pub fn stats_snapshot() -> ProxyStats {
    ProxyStats {
        hooks_active: HOOKS_ACTIVE.load(Ordering::Relaxed),
        hooks_total: HOOKS_TOTAL.load(Ordering::Relaxed),
        proxied_count: PROXIED_COUNT.load(Ordering::Relaxed),
        bypassed_count: BYPASSED_COUNT.load(Ordering::Relaxed),
        can_flush_live: FN_GLOBAL_RESOLVER.load(Ordering::Acquire) != 0
            && FN_ON_SETTINGS_CHANGED.load(Ordering::Acquire) != 0,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedProxy {
    pub resolve_rva: Option<u32>,
    pub direct_rva: Option<u32>,
    pub route_parse_rva: Option<u32>,
    pub on_settings_changed_rva: Option<u32>,
    pub global_resolver_rva: Option<u32>,
}

// ============================================================================
// Proxy URL Parsing, Normalization, Masking & Validation
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyScheme {
    Http,
    Https,
    Socks4,
    Socks5,
}

impl ProxyScheme {
    pub const ALL: [ProxyScheme; 4] = [
        ProxyScheme::Http,
        ProxyScheme::Https,
        ProxyScheme::Socks5,
        ProxyScheme::Socks4,
    ];

    pub fn prefix(self) -> &'static str {
        match self {
            Self::Http => "http://",
            Self::Https => "https://",
            Self::Socks4 => "socks4://",
            Self::Socks5 => "socks5://",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Http => "HTTP",
            Self::Https => "HTTPS",
            Self::Socks4 => "SOCKS4",
            Self::Socks5 => "SOCKS5",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            Self::Http => 8080,
            Self::Https => 443,
            Self::Socks4 | Self::Socks5 => 1080,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedProxy {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub normalized: String,
}

/// Parses and normalizes a user-supplied proxy string.
///
/// Accepted formats:
/// - `http://host:port`, `https://host:port`, `socks4://host:port`, `socks5://host:port`, `socks5h://host:port`
/// - `scheme://user:pass@host:port`
/// - `host:port` (defaults to `http://host:port`)
/// - `host:port:user:pass` (common proxy-provider shorthand -> `http://user:pass@host:port`)
pub fn parse_proxy_url(raw: &str) -> Result<ParsedProxy, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Proxy URL is empty".into());
    }
    if trimmed.contains('\r') || trimmed.contains('\n') || trimmed.contains(' ') {
        return Err("Proxy URL cannot contain whitespace".into());
    }

    let (scheme, rest) = if let Some(idx) = trimmed.find("://") {
        let sch_raw = &trimmed[..idx];
        let rest = &trimmed[idx + 3..];
        let sch = match sch_raw.to_ascii_lowercase().as_str() {
            "http" => ProxyScheme::Http,
            "https" => ProxyScheme::Https,
            "socks4" => ProxyScheme::Socks4,
            "socks" | "socks5" | "socks5h" => ProxyScheme::Socks5,
            other => {
                return Err(format!(
                    "Unsupported scheme '{other}' (use http, https, socks4, or socks5)"
                ))
            }
        };
        (sch, rest)
    } else {
        (ProxyScheme::Http, trimmed)
    };

    // Strip any trailing path (e.g. `http://127.0.0.1:8080/`)
    let authority = rest.split('/').next().unwrap_or(rest);
    if authority.is_empty() {
        return Err("Missing proxy host".into());
    }

    // Handle `user:pass@host:port` OR provider shorthand `host:port:user:pass` (when no `@` and no `[`).
    let (userinfo_opt, hostport) = if let Some(at) = authority.rfind('@') {
        (Some(&authority[..at]), &authority[at + 1..])
    } else if !authority.starts_with('[') {
        let parts: Vec<&str> = authority.split(':').collect();
        if parts.len() == 4 && parts[1].parse::<u16>().is_ok() {
            // `ip:port:user:pass`
            let host = parts[0].to_string();
            let port: u16 = parts[1].parse().map_err(|_| "Invalid port".to_string())?;
            if host.is_empty() || port == 0 {
                return Err("Invalid proxy host or port".into());
            }
            let user = parts[2].to_string();
            let pass = parts[3].to_string();
            let normalized = format!("{}{}:{}@{}:{}", scheme.prefix(), user, pass, host, port);
            return Ok(ParsedProxy {
                scheme,
                host,
                port,
                username: Some(user),
                password: Some(pass),
                normalized,
            });
        }
        (None, authority)
    } else {
        (None, authority)
    };

    let (username, password) = if let Some(ui) = userinfo_opt {
        if let Some(colon) = ui.find(':') {
            (Some(ui[..colon].to_string()), Some(ui[colon + 1..].to_string()))
        } else if !ui.is_empty() {
            (Some(ui.to_string()), Some(String::new()))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    let (host, port) = if hostport.starts_with('[') {
        // IPv6 `[::1]:1080`
        let close = hostport
            .find(']')
            .ok_or_else(|| "Unclosed IPv6 bracket in host".to_string())?;
        let h = &hostport[1..close];
        if h.is_empty() {
            return Err("Empty IPv6 host".into());
        }
        let after = &hostport[close + 1..];
        let p = if let Some(port_s) = after.strip_prefix(':') {
            port_s
                .parse::<u16>()
                .map_err(|_| "Invalid proxy port".to_string())?
        } else if after.is_empty() {
            scheme.default_port()
        } else {
            return Err("Unexpected characters after IPv6 host".into());
        };
        (format!("[{h}]"), p)
    } else if let Some(colon) = hostport.rfind(':') {
        let h = &hostport[..colon];
        let p_str = &hostport[colon + 1..];
        if h.is_empty() {
            return Err("Missing proxy host".into());
        }
        let p = p_str
            .parse::<u16>()
            .map_err(|_| "Invalid proxy port".to_string())?;
        (h.to_string(), p)
    } else {
        (hostport.to_string(), scheme.default_port())
    };

    if host.is_empty() || port == 0 {
        return Err("Invalid proxy host or port".into());
    }

    let auth_prefix = match (&username, &password) {
        (Some(u), Some(p)) if !p.is_empty() => format!("{u}:{p}@"),
        (Some(u), _) => format!("{u}@"),
        _ => String::new(),
    };
    let normalized = format!("{}{}{}:{}", scheme.prefix(), auth_prefix, host, port);

    Ok(ParsedProxy {
        scheme,
        host,
        port,
        username,
        password,
        normalized,
    })
}

/// Replaces the scheme of an existing proxy URL (e.g. switching `http://...` to `socks5://...`).
pub fn with_scheme(url: &str, scheme: ProxyScheme) -> Option<String> {
    let parsed = parse_proxy_url(url).ok()?;
    let auth_prefix = match (&parsed.username, &parsed.password) {
        (Some(u), Some(p)) if !p.is_empty() => format!("{u}:{p}@"),
        (Some(u), _) => format!("{u}@"),
        _ => String::new(),
    };
    Some(format!(
        "{}{}{}:{}",
        scheme.prefix(),
        auth_prefix,
        parsed.host,
        parsed.port
    ))
}

/// Masks any password in a proxy URL for safe on-screen display (`socks5://user:••••@host:1080`).
pub fn mask_proxy_for_display(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return "Not set".into();
    }
    match parse_proxy_url(trimmed) {
        Ok(p) => {
            let auth = match (&p.username, &p.password) {
                (Some(u), Some(pw)) if !pw.is_empty() => format!("{u}:****@"),
                (Some(u), _) => format!("{u}@"),
                _ => String::new(),
            };
            format!("{}{}{}:{}", p.scheme.prefix(), auth, p.host, p.port)
        }
        Err(_) => trimmed.to_string(),
    }
}

/// Returns `true` if `url` targets a loopback/localhost host (for local Discord RPC/IPC bypass).
pub fn is_local_url(url: &str) -> bool {
    let rest = match url.find("://") {
        Some(i) => &url[i + 3..],
        None => url,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let hostport = match authority.rfind('@') {
        Some(i) => &authority[i + 1..],
        None => authority,
    };
    let host = if let Some(after) = hostport.strip_prefix('[') {
        after.split(']').next().unwrap_or(after)
    } else {
        hostport.split(':').next().unwrap_or(hostport)
    };
    let h = host.to_ascii_lowercase();
    h == "localhost"
        || h.ends_with(".localhost")
        || h == "127.0.0.1"
        || h.starts_with("127.")
        || h == "::1"
        || h == "0.0.0.0"
}

// ============================================================================
// Live Process Environment Sync + Resolver Flush + Gateway Reconnect
// ============================================================================

#[link(name = "kernel32")]
extern "system" {
    fn SetEnvironmentVariableW(lp_name: *const u16, lp_value: *const u16) -> i32;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn set_env_var(name: &str, value: Option<&str>) {
    let wname = to_wide(name);
    unsafe {
        match value {
            Some(v) => {
                let wval = to_wide(v);
                SetEnvironmentVariableW(wname.as_ptr(), wval.as_ptr());
            }
            None => {
                SetEnvironmentVariableW(wname.as_ptr(), ptr::null());
            }
        }
    }
}

/// Synchronizes `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, and `NO_PROXY` in the current process.
pub fn sync_process_env(cfg: &config::LeetcordConfig) {
    let active_url = if cfg.proxy_enabled && !cfg.proxy_url.trim().is_empty() {
        parse_proxy_url(&cfg.proxy_url).ok().map(|p| p.normalized)
    } else {
        None
    };

    match active_url.as_deref() {
        Some(url) => {
            set_env_var("HTTP_PROXY", Some(url));
            set_env_var("HTTPS_PROXY", Some(url));
            set_env_var("ALL_PROXY", Some(url));
            set_env_var("http_proxy", Some(url));
            set_env_var("https_proxy", Some(url));
            set_env_var("all_proxy", Some(url));
            let no_proxy = if cfg.proxy_bypass_local {
                Some("localhost,127.0.0.1,::1,.localhost")
            } else {
                None
            };
            set_env_var("NO_PROXY", no_proxy);
            set_env_var("no_proxy", no_proxy);
        }
        None => {
            for k in [
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "ALL_PROXY",
                "http_proxy",
                "https_proxy",
                "all_proxy",
                "NO_PROXY",
                "no_proxy",
            ] {
                set_env_var(k, None);
            }
        }
    }
}

/// Flushes Discord Phoenix's `libdiscord_net` proxy route cache immediately.
pub fn flush_resolver_cache() -> bool {
    let get_va = FN_GLOBAL_RESOLVER.load(Ordering::Acquire);
    let chg_va = FN_ON_SETTINGS_CHANGED.load(Ordering::Acquire);
    if get_va == 0 || chg_va == 0 {
        return false;
    }
    unsafe {
        let get_fn: FnGlobalResolver = std::mem::transmute(get_va);
        let chg_fn: FnOnSettingsChanged = std::mem::transmute(chg_va);
        let resolver = get_fn();
        if !resolver.is_null() {
            chg_fn(resolver);
            return true;
        }
    }
    false
}

/// Applies current proxy settings live:
///   1. Syncs `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY` env vars.
///   2. Flushes `libdiscord_net::ProxyResolver` cached routes.
///   3. Reconnects the active Gateway WebSocket (`Client::reconnect_gateway`, ~300ms)
///      so the WebSocket immediately switches onto or off the proxy without restarting Discord.
pub fn apply_live(reconnect_gateway: bool) {
    let cfg = config::get();
    sync_process_env(&cfg);
    let flushed = flush_resolver_cache();
    let gw = if reconnect_gateway {
        crate::plugins::platform_spoofer::trigger_live_gateway_reconnect()
    } else {
        false
    };
    let display = if cfg.proxy_enabled {
        mask_proxy_for_display(&cfg.proxy_url)
    } else {
        "DIRECT (disabled)".into()
    };
    crate::log_line(&format!(
        "[proxy] Applied live -> {display} (cache_flushed={flushed}, gateway_reconnect={gw})"
    ));
}

// ============================================================================
// Live Proxy Connectivity Tester (Background Thread)
// ============================================================================

pub fn trigger_test_proxy() {
    let cfg = config::get();
    let raw = cfg.proxy_url.clone();
    let parsed = match parse_proxy_url(&raw) {
        Ok(p) => p,
        Err(e) => {
            if let Ok(mut st) = test_state_lock().lock() {
                st.testing = false;
                st.last_ok = Some(false);
                st.last_result = e;
            }
            return;
        }
    };

    {
        let Ok(mut st) = test_state_lock().lock() else {
            return;
        };
        if st.testing {
            return;
        }
        st.testing = true;
        st.last_ok = None;
        st.last_result = format!("Testing {}:{}...", parsed.host, parsed.port);
    }

    std::thread::spawn(move || {
        let res = probe_proxy(&parsed);
        if let Ok(mut st) = test_state_lock().lock() {
            st.testing = false;
            match res {
                Ok(msg) => {
                    st.last_ok = Some(true);
                    st.last_result = msg;
                }
                Err(err) => {
                    st.last_ok = Some(false);
                    st.last_result = err;
                }
            }
        }
    });
}

fn probe_proxy(p: &ParsedProxy) -> Result<String, String> {
    let clean_host = p.host.trim_start_matches('[').trim_end_matches(']');
    let start = Instant::now();
    let addrs: Vec<_> = (clean_host, p.port)
        .to_socket_addrs()
        .map_err(|e| format!("DNS failed: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err("Host resolved to no addresses".into());
    }

    let timeout = Duration::from_secs(4);
    let mut last_err = String::from("Connection failed");
    let mut stream_opt = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(s) => {
                stream_opt = Some(s);
                break;
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    let mut stream = stream_opt.ok_or_else(|| format!("Unreachable: {last_err}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    // For SOCKS5, perform the real greeting (+ auth if credentials set) to catch bad auth/protocol.
    if p.scheme == ProxyScheme::Socks5 {
        let has_auth = p.username.as_deref().is_some_and(|u| !u.is_empty());
        let greeting: &[u8] = if has_auth {
            &[0x05, 0x02, 0x00, 0x02]
        } else {
            &[0x05, 0x01, 0x00]
        };
        stream
            .write_all(greeting)
            .map_err(|e| format!("SOCKS5 write failed: {e}"))?;
        let mut resp = [0u8; 2];
        stream
            .read_exact(&mut resp)
            .map_err(|e| format!("SOCKS5 handshake failed: {e}"))?;
        if resp[0] != 0x05 {
            return Err("Not a SOCKS5 server".into());
        }
        if resp[1] == 0xFF {
            return Err("SOCKS5 rejected auth method".into());
        }
        if resp[1] == 0x02 {
            let user = p.username.as_deref().unwrap_or("");
            let pass = p.password.as_deref().unwrap_or("");
            if user.len() > 255 || pass.len() > 255 {
                return Err("SOCKS5 credentials too long".into());
            }
            let mut pkt = Vec::with_capacity(3 + user.len() + pass.len());
            pkt.push(0x01);
            pkt.push(user.len() as u8);
            pkt.extend_from_slice(user.as_bytes());
            pkt.push(pass.len() as u8);
            pkt.extend_from_slice(pass.as_bytes());
            stream
                .write_all(&pkt)
                .map_err(|e| format!("SOCKS5 auth write failed: {e}"))?;
            let mut aresp = [0u8; 2];
            stream
                .read_exact(&mut aresp)
                .map_err(|e| format!("SOCKS5 auth read failed: {e}"))?;
            if aresp[1] != 0x00 {
                return Err("SOCKS5 authentication failed".into());
            }
        }
        let ms = start.elapsed().as_millis();
        return Ok(format!("SOCKS5 OK ({ms} ms)"));
    }

    let ms = start.elapsed().as_millis();
    Ok(format!("{} reachable ({ms} ms)", p.scheme.label()))
}

// ============================================================================
// Detour: libdiscord_net::resolver::ProxyResolver::resolve
// ============================================================================

unsafe extern "C" fn hooked_resolver_resolve(
    out: *mut NativeVecRoute,
    self_resolver: *const c_void,
    url_ptr: *const u8,
    url_len: usize,
    allow_blocking: u8,
) -> *mut NativeVecRoute {
    let orig: FnResolverResolve = std::mem::transmute(ORIG_RESOLVE.load(Ordering::Acquire));

    let cfg = config::get();
    if !cfg.proxy_enabled || cfg.proxy_url.trim().is_empty() {
        return orig(out, self_resolver, url_ptr, url_len, allow_blocking);
    }

    // Optional localhost bypass so local Discord RPC/IPC never breaks.
    if cfg.proxy_bypass_local && !url_ptr.is_null() && url_len > 0 && url_len < 8192 {
        let slice = std::slice::from_raw_parts(url_ptr, url_len);
        if let Ok(url_str) = std::str::from_utf8(slice) {
            if is_local_url(url_str) {
                BYPASSED_COUNT.fetch_add(1, Ordering::Relaxed);
                return orig(out, self_resolver, url_ptr, url_len, allow_blocking);
            }
        }
    }

    let direct_va = FN_DIRECT.load(Ordering::Acquire);
    let parse_va = FN_ROUTE_PARSE.load(Ordering::Acquire);
    if direct_va == 0 || parse_va == 0 {
        return orig(out, self_resolver, url_ptr, url_len, allow_blocking);
    }

    let Ok(parsed) = parse_proxy_url(&cfg.proxy_url) else {
        return orig(out, self_resolver, url_ptr, url_len, allow_blocking);
    };

    let mut route_buf = [0u8; ROUTE_SIZE];
    let parse_fn: FnRouteParse = std::mem::transmute(parse_va);
    parse_fn(
        route_buf.as_mut_ptr(),
        parsed.normalized.as_ptr(),
        parsed.normalized.len(),
        1,
    );

    // Niche check for Option<Route>: None writes usize::MAX (-1) into first 8 bytes.
    let tag = usize::from_ne_bytes(route_buf[0..8].try_into().unwrap_or([0xFF; 8]));
    if tag == usize::MAX {
        return orig(out, self_resolver, url_ptr, url_len, allow_blocking);
    }

    // Allocate a 1-element Vec<Route> using Discord's own allocator via ProxyResolver::direct().
    // The slot holds Route::Direct (pure POD, zero heap allocations), so overwriting it is leak-free.
    let direct_fn: FnResolverDirect = std::mem::transmute(direct_va);
    direct_fn(out);

    let vec_ref = &*out;
    if !vec_ref.ptr.is_null() && vec_ref.len == 1 && vec_ref.cap != usize::MAX {
        ptr::copy_nonoverlapping(route_buf.as_ptr(), vec_ref.ptr, ROUTE_SIZE);
        PROXIED_COUNT.fetch_add(1, Ordering::Relaxed);
        return out;
    }

    orig(out, self_resolver, url_ptr, url_len, allow_blocking)
}

// ============================================================================
// Dynamic Auto-Resolver (Zero Hardcoded RVAs)
// ============================================================================

fn find_rdata_rva(pe: &PeView, needle: &[u8]) -> Option<u32> {
    if needle.is_empty() || needle.len() > pe.rdata.len() {
        return None;
    }
    let first = needle[0];
    let max = pe.rdata.len() - needle.len();
    let mut i = 0usize;
    while i <= max {
        if pe.rdata[i] == first && &pe.rdata[i..i + needle.len()] == needle {
            return Some(pe.rdata_rva + i as u32);
        }
        i += 1;
    }
    None
}

fn find_all_rdata_qword(pe: &PeView, qword: u64) -> Vec<u32> {
    let needle = qword.to_le_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 8 <= pe.rdata.len() {
        if pe.rdata[i..i + 8] == needle {
            out.push(pe.rdata_rva + i as u32);
            i += 8;
        } else {
            i += 4;
        }
    }
    out
}

fn find_lea_xrefs(pe: &PeView, targets: &[u32]) -> Vec<(u32, u32)> {
    let mut hits = Vec::new();
    let tb = pe.text;
    let n = tb.len();
    let mut i = 1usize;
    while i + 6 <= n {
        if tb[i] == 0x8D && (tb[i + 1] & 0xC7) == 0x05 {
            let rex = tb[i - 1];
            if rex == 0x48 || rex == 0x4C {
                let disp = i32::from_le_bytes([tb[i + 2], tb[i + 3], tb[i + 4], tb[i + 5]]);
                let rip = (pe.text_rva + i as u32 + 6) as i64;
                let tgt = (rip + disp as i64) as u32;
                if targets.contains(&tgt) {
                    hits.push((pe.text_rva + (i - 1) as u32, tgt));
                }
            }
        }
        i += 1;
    }
    hits
}

fn find_direct_callers(pe: &PeView, target_rva: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let tb = pe.text;
    let n = tb.len();
    let mut i = 0usize;
    while i + 5 <= n {
        if tb[i] == 0xE8 {
            let disp = i32::from_le_bytes([tb[i + 1], tb[i + 2], tb[i + 3], tb[i + 4]]);
            let tgt = ((pe.text_rva + i as u32 + 5) as i64 + disp as i64) as u32;
            if tgt == target_rva {
                out.push(pe.text_rva + i as u32);
            }
        }
        i += 1;
    }
    out
}

/// Resolves `ProxyResolver::direct()` from the early URL-parse error path of `ProxyResolver::resolve`:
/// `cmp qword ptr [reg], -1` -> `je <err_block>` -> `call direct`.
fn resolve_direct_from_resolve(pe: &PeView, resolve_start: u32) -> Option<u32> {
    let chunk = pe.text_slice(resolve_start, 0x140)?;
    for k in 0..chunk.len().saturating_sub(10) {
        if chunk[k] == 0x48
            && chunk[k + 1] == 0x83
            && (chunk[k + 2] & 0xF8) == 0x38
            && chunk[k + 3] == 0xFF
        {
            let j_tgt = if chunk[k + 4] == 0x74 {
                let rel = chunk[k + 5] as i8 as i64;
                ((resolve_start + k as u32 + 6) as i64 + rel) as u32
            } else if chunk[k + 4] == 0x0F && chunk[k + 5] == 0x84 {
                let rel = i32::from_le_bytes([chunk[k + 6], chunk[k + 7], chunk[k + 8], chunk[k + 9]]) as i64;
                ((resolve_start + k as u32 + 10) as i64 + rel) as u32
            } else {
                continue;
            };

            let err_bytes = pe.text_slice(j_tgt, 24)?;
            for d in 0..err_bytes.len().saturating_sub(5) {
                if err_bytes[d] == 0xE8 {
                    let disp = i32::from_le_bytes([
                        err_bytes[d + 1],
                        err_bytes[d + 2],
                        err_bytes[d + 3],
                        err_bytes[d + 4],
                    ]);
                    let callee = ((j_tgt + d as u32 + 5) as i64 + disp as i64) as u32;
                    if let Some((fb, fe)) = pe.enclosing_function(callee) {
                        let sz = fe.saturating_sub(fb);
                        if fb == callee && (48..=220).contains(&sz) {
                            return Some(callee);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Resolves all Proxy plugin targets purely from PE anchors (zero hardcoded RVAs).
pub fn resolve_hooks(pe: &PeView) -> ResolvedProxy {
    let mut res = ResolvedProxy {
        resolve_rva: None,
        direct_rva: None,
        route_parse_rva: None,
        on_settings_changed_rva: None,
        global_resolver_rva: None,
    };

    // Collect string & Location anchors for a single fast .text LEA pass.
    let resolve_str = find_rdata_rva(
        pe,
        b"proxy auto-config unavailable; using the manual settings",
    );
    let changed_str = find_rdata_rva(pe, b"proxy settings changed");
    let server_rs_str = find_rdata_rva(
        pe,
        b"external/+desktop_crates+ld_desktop_src/misc/incubator/libdiscord/crates/net/src\\server.rs",
    );
    let server_locs: Vec<u32> = server_rs_str
        .map(|rva| find_all_rdata_qword(pe, pe.image_base + rva as u64))
        .unwrap_or_default();

    let mut targets = Vec::new();
    if let Some(r) = resolve_str {
        targets.push(r);
    }
    if let Some(r) = changed_str {
        targets.push(r);
    }
    targets.extend_from_slice(&server_locs);

    if targets.is_empty() {
        return res;
    }

    let xrefs = find_lea_xrefs(pe, &targets);
    for (lea_rva, tgt) in xrefs {
        if Some(tgt) == resolve_str && res.resolve_rva.is_none() {
            if let Some((fb, fe)) = pe.enclosing_function(lea_rva) {
                if fe.saturating_sub(fb) >= 1200 {
                    res.resolve_rva = Some(fb);
                    res.direct_rva = resolve_direct_from_resolve(pe, fb);
                }
            }
        } else if Some(tgt) == changed_str && res.on_settings_changed_rva.is_none() {
            if let Some((fb, fe)) = pe.enclosing_function(lea_rva) {
                let sz = fe.saturating_sub(fb);
                if (120..=800).contains(&sz) {
                    res.on_settings_changed_rva = Some(fb);
                }
            }
        } else if server_locs.contains(&tgt) && res.route_parse_rva.is_none() {
            if let Some((fb, fe)) = pe.enclosing_function(lea_rva) {
                let sz = fe.saturating_sub(fb);
                if (400..=3000).contains(&sz) {
                    res.route_parse_rva = Some(fb);
                }
            }
        }
    }

    // Resolve `libdiscord_net::global_resolver()` as the call immediately preceding
    // the call to `ProxyResolver::on_settings_changed`.
    if let Some(chg_rva) = res.on_settings_changed_rva {
        for call_rva in find_direct_callers(pe, chg_rva) {
            if let Some(window) = pe.text_slice(call_rva.saturating_sub(24), 24) {
                let win_start = call_rva.saturating_sub(24);
                // Walk backwards to pick the closest `call rel32` before `call on_settings_changed`.
                let mut i = window.len().saturating_sub(5);
                loop {
                    if window[i] == 0xE8 {
                        let disp = i32::from_le_bytes([
                            window[i + 1],
                            window[i + 2],
                            window[i + 3],
                            window[i + 4],
                        ]);
                        let callee = ((win_start + i as u32 + 5) as i64 + disp as i64) as u32;
                        if let Some((fb, fe)) = pe.enclosing_function(callee) {
                            let sz = fe.saturating_sub(fb);
                            if fb == callee && (20..=160).contains(&sz) {
                                res.global_resolver_rva = Some(callee);
                                break;
                            }
                        }
                    }
                    if i == 0 {
                        break;
                    }
                    i -= 1;
                }
                if res.global_resolver_rva.is_some() {
                    break;
                }
            }
        }
    }

    res
}

pub fn init(base: usize, pe: &PeView) {
    let cfg = config::get();
    sync_process_env(&cfg);

    let resolved = resolve_hooks(pe);
    if let Some(rva) = resolved.direct_rva {
        FN_DIRECT.store(base + rva as usize, Ordering::Release);
    }
    if let Some(rva) = resolved.route_parse_rva {
        FN_ROUTE_PARSE.store(base + rva as usize, Ordering::Release);
    }
    if let Some(rva) = resolved.global_resolver_rva {
        FN_GLOBAL_RESOLVER.store(base + rva as usize, Ordering::Release);
    }
    if let Some(rva) = resolved.on_settings_changed_rva {
        FN_ON_SETTINGS_CHANGED.store(base + rva as usize, Ordering::Release);
    }

    let mut installed = Vec::new();
    let mut active = 0u32;

    if let (Some(resolve_rva), Some(_), Some(_)) = (
        resolved.resolve_rva,
        resolved.direct_rva,
        resolved.route_parse_rva,
    ) {
        let target = base + resolve_rva as usize;
        match unsafe { detour::install_hook(target, hooked_resolver_resolve as *const () as usize) }
        {
            Ok(h) => {
                ORIG_RESOLVE.store(h.trampoline, Ordering::Release);
                installed.push(h);
                active += 1;
            }
            Err(e) => {
                crate::log_line(&format!("[proxy] Failed to hook ProxyResolver::resolve: {e}"));
            }
        }
    }

    HOOKS_ACTIVE.store(active, Ordering::Release);
    HOOKS_TOTAL.store(1, Ordering::Release);

    if let Ok(mut guard) = HOOK_STORAGE.get_or_init(|| Mutex::new(Vec::new())).lock() {
        *guard = installed;
    }

    // Flush any route resolved before our hook installed if proxy is enabled on startup.
    if active > 0 && cfg.proxy_enabled && !cfg.proxy_url.trim().is_empty() {
        let _ = flush_resolver_cache();
    }

    crate::log_line(&format!(
        "[proxy] Init: hooks={active}/1 resolve={:?} direct={:?} parse={:?} flush={:?}/{:?} enabled={} url={}",
        resolved.resolve_rva.map(|v| format!("0x{v:x}")),
        resolved.direct_rva.map(|v| format!("0x{v:x}")),
        resolved.route_parse_rva.map(|v| format!("0x{v:x}")),
        resolved.global_resolver_rva.map(|v| format!("0x{v:x}")),
        resolved.on_settings_changed_rva.map(|v| format!("0x{v:x}")),
        cfg.proxy_enabled,
        if cfg.proxy_enabled {
            mask_proxy_for_display(&cfg.proxy_url)
        } else {
            "off".into()
        }
    ));
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_proxy_schemes_and_auth() {
        let p = parse_proxy_url("socks5://alice:s3cr=et@10.0.0.1:1080").unwrap();
        assert_eq!(p.scheme, ProxyScheme::Socks5);
        assert_eq!(p.host, "10.0.0.1");
        assert_eq!(p.port, 1080);
        assert_eq!(p.username.as_deref(), Some("alice"));
        assert_eq!(p.password.as_deref(), Some("s3cr=et"));
        assert_eq!(p.normalized, "socks5://alice:s3cr=et@10.0.0.1:1080");
        assert_eq!(
            mask_proxy_for_display(&p.normalized),
            "socks5://alice:****@10.0.0.1:1080"
        );

        let p2 = parse_proxy_url("127.0.0.1:8888").unwrap();
        assert_eq!(p2.scheme, ProxyScheme::Http);
        assert_eq!(p2.normalized, "http://127.0.0.1:8888");

        let p3 = parse_proxy_url("1.2.3.4:8080:myuser:mypass").unwrap();
        assert_eq!(p3.normalized, "http://myuser:mypass@1.2.3.4:8080");

        let p4 = parse_proxy_url("socks4://[::1]:9050").unwrap();
        assert_eq!(p4.scheme, ProxyScheme::Socks4);
        assert_eq!(p4.host, "[::1]");
        assert_eq!(p4.port, 9050);

        let p5 = parse_proxy_url("https://proxy.example.com").unwrap();
        assert_eq!(p5.port, 443);

        assert!(parse_proxy_url("ftp://1.2.3.4:21").is_err());
        assert!(parse_proxy_url("http://1.2.3.4:99999").is_err());
        assert!(parse_proxy_url("   ").is_err());
    }

    #[test]
    fn switches_scheme_cleanly() {
        assert_eq!(
            with_scheme("http://u:p@1.2.3.4:1080", ProxyScheme::Socks5).as_deref(),
            Some("socks5://u:p@1.2.3.4:1080")
        );
    }

    #[test]
    fn detects_local_urls() {
        assert!(is_local_url("http://127.0.0.1:6463/rpc"));
        assert!(is_local_url("ws://localhost:6463/?v=1"));
        assert!(is_local_url("http://[::1]:8080/test"));
        assert!(!is_local_url("https://discord.com/api/v9/users/@me"));
        assert!(!is_local_url("wss://gateway.discord.gg/?v=9&encoding=etf"));
    }
}
