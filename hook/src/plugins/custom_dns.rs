//! Leetcord Built-in Plugin: Custom DNS
//!
//! Intercepts Discord Phoenix's OS-level DNS lookups (`ws2_32.dll!getaddrinfo` +
//! `freeaddrinfo`) and resolves hostnames directly against user-chosen DNS servers
//! (DNS.SB, Quad9, Mullvad, Cloudflare, Google, or Custom IPv4/IPv6) via a built-in
//! zero-dependency RFC 1035 UDP/TCP DNS client with TTL caching.
//!
//! Because interception happens at `ws2_32!getaddrinfo` instead of rewriting HTTP URLs,
//! TLS SNI, certificate validation, HTTP `Host`, WebSocket Gateway, CDN, Media, and
//! Voice UDP endpoints all work transparently with zero breakage.
//!
//! Zero hardcoded RVAs: resolves `getaddrinfo` / `freeaddrinfo` dynamically from `ws2_32.dll`.

#![allow(dead_code)]

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::config::{self, DnsProvider};
use crate::detour;

// ============================================================================
// WinSock2 FFI Types
// ============================================================================

const AF_UNSPEC: c_int = 0;
const AF_INET: c_int = 2;
const AF_INET6: c_int = 23;
const SOCK_STREAM: c_int = 1;
const IPPROTO_TCP: c_int = 6;
const AI_PASSIVE: c_int = 0x0001;
const AI_NUMERICHOST: c_int = 0x0004;
const WSAHOST_NOT_FOUND: c_int = 11001;

#[repr(C)]
struct ADDRINFOA {
    ai_flags: c_int,
    ai_family: c_int,
    ai_socktype: c_int,
    ai_protocol: c_int,
    ai_addrlen: usize,
    ai_canonname: *mut c_char,
    ai_addr: *mut u8,
    ai_next: *mut ADDRINFOA,
}

#[repr(C)]
struct SOCKADDR_IN {
    sin_family: u16,
    sin_port: u16,
    sin_addr: [u8; 4],
    sin_zero: [u8; 8],
}

#[repr(C)]
struct SOCKADDR_IN6 {
    sin6_family: u16,
    sin6_port: u16,
    sin6_flowinfo: u32,
    sin6_addr: [u8; 16],
    sin6_scope_id: u32,
}

type FnGetAddrInfo = unsafe extern "system" fn(
    p_node_name: *const c_char,
    p_service_name: *const c_char,
    p_hints: *const ADDRINFOA,
    pp_result: *mut *mut ADDRINFOA,
) -> c_int;

type FnFreeAddrInfo = unsafe extern "system" fn(p_addr_info: *mut ADDRINFOA);

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, proc_name: *const u8) -> *const c_void;
    fn VirtualProtect(
        addr: *mut c_void,
        size: usize,
        new_protect: u32,
        old_protect: *mut u32,
    ) -> i32;
}

// ============================================================================
// Runtime State & Telemetry
// ============================================================================

static HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static HOOKS_TOTAL: AtomicU32 = AtomicU32::new(1);
static RESOLVED_COUNT: AtomicU64 = AtomicU64::new(0);
static CACHE_HIT_COUNT: AtomicU64 = AtomicU64::new(0);
static FALLBACK_COUNT: AtomicU64 = AtomicU64::new(0);
static FAILED_COUNT: AtomicU64 = AtomicU64::new(0);
static TX_ID_SEQ: AtomicU16 = AtomicU16::new(0x4210);
/// Automatically flips `true` when raw UDP/53 is blocked on the host network,
/// switching preset providers directly to RFC 8484 DNS-over-HTTPS (HTTP/2).
static PREFER_DOH: AtomicBool = AtomicBool::new(false);

static ORIG_GETADDRINFO: AtomicUsize = AtomicUsize::new(0);
static HOOK_STORAGE: OnceLock<Mutex<Vec<detour::HookResult>>> = OnceLock::new();

#[derive(Clone, Debug)]
struct CacheEntry {
    ips: Vec<IpAddr>,
    expires_at: Instant,
    server: String,
}

static DNS_CACHE: OnceLock<Mutex<HashMap<(String, u16), CacheEntry>>> = OnceLock::new();

#[derive(Clone, Debug, Default)]
pub struct DnsTestState {
    pub testing: bool,
    pub last_result: String,
    pub last_ok: Option<bool>,
}

static TEST_STATE: OnceLock<Mutex<DnsTestState>> = OnceLock::new();

thread_local! {
    static IN_CUSTOM_DNS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[derive(Clone, Copy, Debug)]
pub struct CustomDnsStats {
    pub hooks_active: u32,
    pub hooks_total: u32,
    pub resolved_count: u64,
    pub cache_hit_count: u64,
    pub fallback_count: u64,
    pub failed_count: u64,
    pub cache_entries: usize,
}

fn cache_lock() -> &'static Mutex<HashMap<(String, u16), CacheEntry>> {
    DNS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn test_state_lock() -> &'static Mutex<DnsTestState> {
    TEST_STATE.get_or_init(|| Mutex::new(DnsTestState::default()))
}

pub fn test_state_snapshot() -> DnsTestState {
    test_state_lock()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn stats_snapshot() -> CustomDnsStats {
    let cache_entries = cache_lock().lock().map(|g| g.len()).unwrap_or(0);
    CustomDnsStats {
        hooks_active: HOOKS_ACTIVE.load(Ordering::Relaxed),
        hooks_total: HOOKS_TOTAL.load(Ordering::Relaxed),
        resolved_count: RESOLVED_COUNT.load(Ordering::Relaxed),
        cache_hit_count: CACHE_HIT_COUNT.load(Ordering::Relaxed),
        fallback_count: FALLBACK_COUNT.load(Ordering::Relaxed),
        failed_count: FAILED_COUNT.load(Ordering::Relaxed),
        cache_entries,
    }
}

pub fn clear_cache() -> usize {
    if let Ok(mut g) = cache_lock().lock() {
        let n = g.len();
        g.clear();
        n
    } else {
        0
    }
}

pub fn on_config_changed() {
    PREFER_DOH.store(false, Ordering::Release);
    clear_cache();
}

// ============================================================================
// Server Selection & IP Validation
// ============================================================================

pub fn parse_dns_server_list(cfg: &config::LeetcordConfig, want_v6: bool) -> Vec<IpAddr> {
    let mut out = Vec::new();
    match cfg.custom_dns_provider {
        DnsProvider::Custom => {
            let candidates: &[&str] = if want_v6 {
                &[
                    cfg.custom_dns_v6_primary.as_str(),
                    cfg.custom_dns_v6_secondary.as_str(),
                    cfg.custom_dns_v4_primary.as_str(),
                    cfg.custom_dns_v4_secondary.as_str(),
                ]
            } else {
                &[
                    cfg.custom_dns_v4_primary.as_str(),
                    cfg.custom_dns_v4_secondary.as_str(),
                    cfg.custom_dns_v6_primary.as_str(),
                    cfg.custom_dns_v6_secondary.as_str(),
                ]
            };
            for raw in candidates {
                if let Ok(ip) = raw.trim().parse::<IpAddr>() {
                    if !out.contains(&ip) {
                        out.push(ip);
                    }
                }
            }
        }
        provider => {
            let primary_list = if want_v6 {
                provider.preset_v6()
            } else {
                provider.preset_v4()
            };
            let secondary_list = if want_v6 {
                provider.preset_v4()
            } else {
                provider.preset_v6()
            };
            for raw in primary_list.iter().chain(secondary_list.iter()) {
                if let Ok(ip) = raw.parse::<IpAddr>() {
                    if !out.contains(&ip) {
                        out.push(ip);
                    }
                }
            }
        }
    }
    out
}

/// Parses pasted custom DNS input (`"1.1.1.1, 1.0.0.1"`, IPv6, or a DoH `https://.../dns-query` URL)
/// into `(primary, secondary)`.
pub fn parse_custom_dns_input(raw: &str, want_v6: bool) -> Result<(String, String), String> {
    let trimmed = raw.trim();
    if !want_v6 && trimmed.starts_with("https://") && !trimmed.contains(char::is_whitespace) {
        return Ok((trimmed.to_string(), String::new()));
    }
    let mut valid = Vec::new();
    for tok in trimmed.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        let parsed = t
            .parse::<IpAddr>()
            .map_err(|_| format!("Invalid IP address: {t}"))?;
        if want_v6 && !parsed.is_ipv6() {
            return Err(format!("Expected IPv6 address, got {t}"));
        }
        if !want_v6 && !parsed.is_ipv4() {
            return Err(format!("Expected IPv4 address, got {t}"));
        }
        let s = parsed.to_string();
        if !valid.contains(&s) {
            valid.push(s);
        }
    }
    if valid.is_empty() {
        return Err("Clipboard does not contain a valid DNS IP or https:// DoH URL".into());
    }
    let primary = valid[0].clone();
    let secondary = valid.get(1).cloned().unwrap_or_default();
    Ok((primary, secondary))
}

pub fn active_doh_url(cfg: &config::LeetcordConfig) -> Option<String> {
    if cfg.custom_dns_provider == DnsProvider::Custom {
        let p = cfg.custom_dns_v4_primary.trim();
        if p.starts_with("https://") {
            return Some(p.to_string());
        }
        return None;
    }
    cfg.custom_dns_provider.doh_url().map(ToString::to_string)
}

pub fn active_servers_summary(cfg: &config::LeetcordConfig) -> String {
    if cfg.custom_dns_provider == DnsProvider::Custom
        && cfg.custom_dns_v4_primary.trim().starts_with("https://")
    {
        return cfg.custom_dns_v4_primary.trim().to_string();
    }
    let servers = parse_dns_server_list(cfg, false);
    if servers.is_empty() {
        return "No DNS servers configured".into();
    }
    servers
        .iter()
        .take(2)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

// ============================================================================
// RFC 1035 Wire-Format DNS Encoder & Decoder (Zero Dependencies)
// ============================================================================

const QTYPE_A: u16 = 1;
const QTYPE_AAAA: u16 = 28;
const QCLASS_IN: u16 = 1;

pub fn encode_dns_query(tx_id: u16, hostname: &str, qtype: u16) -> Result<Vec<u8>, String> {
    let host = hostname.trim().trim_end_matches('.');
    if host.is_empty() || host.len() > 253 {
        return Err("Invalid hostname length".into());
    }

    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&tx_id.to_be_bytes());
    buf.extend_from_slice(&0x0100u16.to_be_bytes()); // RD=1 (recursion desired)
    buf.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
    buf.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT=0
    buf.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT=0
    buf.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT=0

    for label in host.split('.') {
        let lb = label.as_bytes();
        if lb.is_empty() || lb.len() > 63 {
            return Err("Invalid DNS label".into());
        }
        buf.push(lb.len() as u8);
        buf.extend_from_slice(lb);
    }
    buf.push(0); // root terminator
    buf.extend_from_slice(&qtype.to_be_bytes());
    buf.extend_from_slice(&QCLASS_IN.to_be_bytes());
    Ok(buf)
}

fn skip_dns_name(packet: &[u8], mut offset: usize) -> Result<usize, String> {
    let mut jumps = 0u32;
    while offset < packet.len() {
        let len = packet[offset];
        if len == 0 {
            return Ok(offset + 1);
        }
        if (len & 0xC0) == 0xC0 {
            if offset + 1 >= packet.len() {
                return Err("Truncated DNS compression pointer".into());
            }
            return Ok(offset + 2);
        }
        if (len & 0xC0) != 0 {
            return Err("Invalid DNS label flags".into());
        }
        offset += 1 + (len as usize);
        jumps += 1;
        if jumps > 128 || offset > packet.len() {
            return Err("Malformed DNS name".into());
        }
    }
    Err("Unexpected EOF in DNS name".into())
}

#[derive(Debug, PartialEq, Eq)]
pub struct ParsedDnsResponse {
    pub ips: Vec<IpAddr>,
    pub min_ttl: u32,
    pub truncated: bool,
    pub rcode: u8,
}

pub fn parse_dns_response(packet: &[u8], expected_tx_id: u16) -> Result<ParsedDnsResponse, String> {
    if packet.len() < 12 {
        return Err("DNS response too short".into());
    }
    let tx_id = u16::from_be_bytes([packet[0], packet[1]]);
    if tx_id != expected_tx_id {
        return Err("DNS transaction ID mismatch".into());
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if (flags & 0x8000) == 0 {
        return Err("Packet is not a DNS response".into());
    }
    let truncated = (flags & 0x0200) != 0;
    let rcode = (flags & 0x000F) as u8;
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]);
    let ancount = u16::from_be_bytes([packet[6], packet[7]]);

    let mut off = 12usize;
    for _ in 0..qdcount {
        off = skip_dns_name(packet, off)?;
        if off + 4 > packet.len() {
            return Err("Truncated DNS question".into());
        }
        off += 4;
    }

    let mut ips = Vec::new();
    let mut min_ttl = u32::MAX;
    for _ in 0..ancount {
        off = skip_dns_name(packet, off)?;
        if off + 10 > packet.len() {
            return Err("Truncated DNS answer header".into());
        }
        let rtype = u16::from_be_bytes([packet[off], packet[off + 1]]);
        let rclass = u16::from_be_bytes([packet[off + 2], packet[off + 3]]);
        let ttl = u32::from_be_bytes([
            packet[off + 4],
            packet[off + 5],
            packet[off + 6],
            packet[off + 7],
        ]);
        let rdlength = u16::from_be_bytes([packet[off + 8], packet[off + 9]]) as usize;
        off += 10;
        if off + rdlength > packet.len() {
            return Err("Truncated DNS rdata".into());
        }
        if rclass == QCLASS_IN {
            match (rtype, rdlength) {
                (QTYPE_A, 4) => {
                    let ip = IpAddr::V4(Ipv4Addr::new(
                        packet[off],
                        packet[off + 1],
                        packet[off + 2],
                        packet[off + 3],
                    ));
                    if !ips.contains(&ip) {
                        ips.push(ip);
                    }
                    min_ttl = min_ttl.min(ttl);
                }
                (QTYPE_AAAA, 16) => {
                    let mut oct = [0u8; 16];
                    oct.copy_from_slice(&packet[off..off + 16]);
                    let ip = IpAddr::V6(Ipv6Addr::from(oct));
                    if !ips.contains(&ip) {
                        ips.push(ip);
                    }
                    min_ttl = min_ttl.min(ttl);
                }
                _ => {}
            }
        }
        off += rdlength;
    }

    if min_ttl == u32::MAX {
        min_ttl = 60;
    }
    Ok(ParsedDnsResponse {
        ips,
        min_ttl,
        truncated,
        rcode,
    })
}

fn query_dns_tcp(server: IpAddr, query: &[u8], timeout: Duration) -> Result<Vec<u8>, String> {
    let addr = SocketAddr::new(server, 53);
    let mut stream =
        TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("TCP connect {server}: {e}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let len_be = (query.len() as u16).to_be_bytes();
    stream
        .write_all(&len_be)
        .and_then(|_| stream.write_all(query))
        .map_err(|e| format!("TCP send {server}: {e}"))?;
    let mut resp_len_buf = [0u8; 2];
    stream
        .read_exact(&mut resp_len_buf)
        .map_err(|e| format!("TCP read len {server}: {e}"))?;
    let resp_len = u16::from_be_bytes(resp_len_buf) as usize;
    if resp_len < 12 || resp_len > 16384 {
        return Err("Invalid TCP DNS length".into());
    }
    let mut out = vec![0u8; resp_len];
    stream
        .read_exact(&mut out)
        .map_err(|e| format!("TCP read body {server}: {e}"))?;
    Ok(out)
}

fn query_single_server(
    server: IpAddr,
    hostname: &str,
    qtype: u16,
    timeout: Duration,
) -> Result<ParsedDnsResponse, String> {
    let tx_id = TX_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let query = encode_dns_query(tx_id, hostname, qtype)?;
    let bind_addr = if server.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
    let sock = UdpSocket::bind(bind_addr).map_err(|e| format!("UDP bind failed: {e}"))?;
    let _ = sock.set_read_timeout(Some(timeout));
    let _ = sock.set_write_timeout(Some(timeout));
    let target = SocketAddr::new(server, 53);
    sock.send_to(&query, target)
        .map_err(|e| format!("UDP send {server}: {e}"))?;

    let mut resp_buf = [0u8; 1500];
    let (n, _) = sock
        .recv_from(&mut resp_buf)
        .map_err(|e| format!("UDP recv {server}: {e}"))?;
    let parsed = parse_dns_response(&resp_buf[..n], tx_id)?;
    if parsed.truncated {
        let tcp_raw = query_dns_tcp(server, &query, timeout)?;
        return parse_dns_response(&tcp_raw, tx_id);
    }
    Ok(parsed)
}

#[cfg(windows)]
mod doh_winhttp {
    use super::c_void;

    pub type HINTERNET = *mut c_void;
    pub type BOOL = i32;
    pub type DWORD = u32;
    pub type WORD = u16;

    pub const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: DWORD = 4;
    pub const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: DWORD = 0;
    pub const INTERNET_DEFAULT_HTTPS_PORT: WORD = 443;
    pub const WINHTTP_FLAG_SECURE: DWORD = 0x0080_0000;
    pub const WINHTTP_QUERY_STATUS_CODE: DWORD = 19;
    pub const WINHTTP_QUERY_FLAG_NUMBER: DWORD = 0x2000_0000;
    pub const WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL: DWORD = 133;
    pub const WINHTTP_PROTOCOL_FLAG_HTTP2: DWORD = 0x0000_0001;

    #[link(name = "winhttp")]
    extern "system" {
        pub fn WinHttpOpen(
            pszAgentW: *const u16,
            dwAccessType: DWORD,
            pszProxyW: *const u16,
            pszProxyBypassW: *const u16,
            dwFlags: DWORD,
        ) -> HINTERNET;
        pub fn WinHttpSetTimeouts(
            hInternet: HINTERNET,
            nResolveTimeout: i32,
            nConnectTimeout: i32,
            nSendTimeout: i32,
            nReceiveTimeout: i32,
        ) -> BOOL;
        pub fn WinHttpSetOption(
            hInternet: HINTERNET,
            dwOption: DWORD,
            lpBuffer: *const c_void,
            dwBufferLength: DWORD,
        ) -> BOOL;
        pub fn WinHttpConnect(
            hSession: HINTERNET,
            pswzServerName: *const u16,
            nServerPort: WORD,
            dwReserved: DWORD,
        ) -> HINTERNET;
        pub fn WinHttpOpenRequest(
            hConnect: HINTERNET,
            pwszVerb: *const u16,
            pwszObjectName: *const u16,
            pwszVersion: *const u16,
            pwszReferrer: *const u16,
            ppwszAcceptTypes: *const *const u16,
            dwFlags: DWORD,
        ) -> HINTERNET;
        pub fn WinHttpSendRequest(
            hRequest: HINTERNET,
            lpszHeaders: *const u16,
            dwHeadersLength: DWORD,
            lpOptional: *mut c_void,
            dwOptionalLength: DWORD,
            dwTotalLength: DWORD,
            dwContext: usize,
        ) -> BOOL;
        pub fn WinHttpReceiveResponse(hRequest: HINTERNET, lpReserved: *mut c_void) -> BOOL;
        pub fn WinHttpQueryHeaders(
            hRequest: HINTERNET,
            dwInfoLevel: DWORD,
            pwszName: *const u16,
            lpBuffer: *mut c_void,
            lpdwBufferLength: *mut DWORD,
            lpdwIndex: *mut DWORD,
        ) -> BOOL;
        pub fn WinHttpQueryDataAvailable(
            hRequest: HINTERNET,
            lpdwNumberOfBytesAvailable: *mut DWORD,
        ) -> BOOL;
        pub fn WinHttpReadData(
            hRequest: HINTERNET,
            lpBuffer: *mut c_void,
            dwNumberOfBytesToRead: DWORD,
            lpdwNumberOfBytesRead: *mut DWORD,
        ) -> BOOL;
        pub fn WinHttpCloseHandle(hInternet: HINTERNET) -> BOOL;
    }
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn split_https_host_path(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/dns-query"),
    };
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), path.to_string()))
}

#[cfg(windows)]
fn query_doh_server(
    doh_url: &str,
    hostname: &str,
    qtype: u16,
) -> Result<ParsedDnsResponse, String> {
    use doh_winhttp::*;

    let (host, path) = split_https_host_path(doh_url)
        .ok_or_else(|| format!("Invalid DoH URL: {doh_url}"))?;
    // RFC 8484 Section 4.1: DoH requests use DNS transaction ID 0.
    let tx_id: u16 = 0;
    let mut query = encode_dns_query(tx_id, hostname, qtype)?;

    let agent = wide_z("Leetcord-DoH/1.0");
    let mut sess = unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        )
    };
    if sess.is_null() {
        sess = unsafe {
            WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            )
        };
    }
    if sess.is_null() {
        return Err("WinHttpOpen failed".into());
    }
    unsafe {
        WinHttpSetTimeouts(sess, 3000, 3500, 3500, 4500);
        let h2 = WINHTTP_PROTOCOL_FLAG_HTTP2;
        let _ = WinHttpSetOption(
            sess,
            WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL,
            &h2 as *const DWORD as *const c_void,
            std::mem::size_of::<DWORD>() as DWORD,
        );
    }

    let host_w = wide_z(&host);
    let conn = unsafe { WinHttpConnect(sess, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0) };
    if conn.is_null() {
        unsafe { WinHttpCloseHandle(sess) };
        return Err(format!("DoH connect failed ({host})"));
    }

    let verb = wide_z("POST");
    let path_w = wide_z(&path);
    let req = unsafe {
        WinHttpOpenRequest(
            conn,
            verb.as_ptr(),
            path_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    if req.is_null() {
        unsafe {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(sess);
        }
        return Err("DoH WinHttpOpenRequest failed".into());
    }

    let hdrs = wide_z("Content-Type: application/dns-message\r\nAccept: application/dns-message\r\n");
    let sent = unsafe {
        WinHttpSendRequest(
            req,
            hdrs.as_ptr(),
            (hdrs.len() - 1) as DWORD,
            query.as_mut_ptr() as *mut c_void,
            query.len() as DWORD,
            query.len() as DWORD,
            0,
        )
    };
    if sent == 0 || unsafe { WinHttpReceiveResponse(req, ptr::null_mut()) } == 0 {
        unsafe {
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(sess);
        }
        return Err(format!("DoH request failed ({host})"));
    }

    let mut status: DWORD = 0;
    let mut slen = std::mem::size_of::<DWORD>() as DWORD;
    unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut status as *mut DWORD as *mut c_void,
            &mut slen,
            ptr::null_mut(),
        );
    }

    let mut resp_bytes = Vec::new();
    while resp_bytes.len() < 16 * 1024 {
        let mut avail: DWORD = 0;
        if unsafe { WinHttpQueryDataAvailable(req, &mut avail) } == 0 || avail == 0 {
            break;
        }
        let to_read = (avail as usize).min(4096);
        let mut chunk = vec![0u8; to_read];
        let mut read_n: DWORD = 0;
        if unsafe {
            WinHttpReadData(
                req,
                chunk.as_mut_ptr() as *mut c_void,
                to_read as DWORD,
                &mut read_n,
            )
        } == 0
            || read_n == 0
        {
            break;
        }
        resp_bytes.extend_from_slice(&chunk[..read_n as usize]);
    }

    unsafe {
        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(sess);
    }

    if status != 200 {
        return Err(format!("DoH {host} returned HTTP {status}"));
    }
    parse_dns_response(&resp_bytes, tx_id)
}

pub fn resolve_hostname_with_servers(
    hostname: &str,
    qtype: u16,
    servers: &[IpAddr],
    doh_url: Option<&str>,
    cache_minutes: u32,
    use_cache: bool,
) -> Result<(Vec<IpAddr>, String), String> {
    let key_host = hostname.trim().trim_end_matches('.').to_ascii_lowercase();
    if use_cache {
        if let Ok(mut g) = cache_lock().lock() {
            if let Some(entry) = g.get(&(key_host.clone(), qtype)) {
                if Instant::now() < entry.expires_at {
                    CACHE_HIT_COUNT.fetch_add(1, Ordering::Relaxed);
                    return Ok((entry.ips.clone(), entry.server.clone()));
                }
                g.remove(&(key_host.clone(), qtype));
            }
        }
    }

    let store_cache = |ips: &[IpAddr], min_ttl: u32, srv_str: &str| {
        if !use_cache {
            return;
        }
        let max_ttl = (cache_minutes.clamp(1, 120) as u64) * 60;
        let ttl_secs = (min_ttl as u64).clamp(30, max_ttl);
        if let Ok(mut g) = cache_lock().lock() {
            if g.len() >= 512 {
                let now = Instant::now();
                g.retain(|_, v| v.expires_at > now);
                if g.len() >= 512 {
                    g.clear();
                }
            }
            g.insert(
                (key_host.clone(), qtype),
                CacheEntry {
                    ips: ips.to_vec(),
                    expires_at: Instant::now() + Duration::from_secs(ttl_secs),
                    server: srv_str.to_string(),
                },
            );
        }
    };

    let try_doh = |url: &str| -> Result<(Vec<IpAddr>, String), String> {
        #[cfg(windows)]
        {
            let resp = query_doh_server(url, &key_host, qtype)?;
            if resp.rcode == 3 {
                return Err("NXDOMAIN".into());
            }
            if resp.rcode == 0 && !resp.ips.is_empty() {
                let label = format!("DoH:{url}");
                store_cache(&resp.ips, resp.min_ttl, &label);
                return Ok((resp.ips, label));
            }
            Err(format!("DoH rcode={} (empty)", resp.rcode))
        }
        #[cfg(not(windows))]
        {
            let _ = url;
            Err("DoH unavailable on non-Windows".into())
        }
    };

    // If DoH is explicitly configured (Custom https://) or UDP/53 already proved blocked, go DoH first.
    if let Some(url) = doh_url {
        if servers.is_empty() || PREFER_DOH.load(Ordering::Acquire) {
            if let Ok(res) = try_doh(url) {
                return Ok(res);
            }
        }
    }

    let timeout = Duration::from_millis(1200);
    let mut last_err = String::from("DNS query failed");
    let mut udp_attempted = false;
    for &srv in servers {
        // Avoid pointless IPv6 UDP attempt errors overwriting primary IPv4 errors
        if srv.is_ipv6() && udp_attempted {
            continue;
        }
        udp_attempted = true;
        match query_single_server(srv, &key_host, qtype, timeout) {
            Ok(resp) if resp.rcode == 0 && !resp.ips.is_empty() => {
                let srv_str = srv.to_string();
                store_cache(&resp.ips, resp.min_ttl, &srv_str);
                return Ok((resp.ips, srv_str));
            }
            Ok(resp) if resp.rcode == 3 => {
                return Err("NXDOMAIN".into());
            }
            Ok(resp) => {
                last_err = format!("DNS rcode={} (empty)", resp.rcode);
            }
            Err(e) => {
                last_err = e;
            }
        }
    }

    // Automatic DoH fallback when raw UDP/53 is blocked by ISP/VPN/firewall
    if let Some(url) = doh_url {
        match try_doh(url) {
            Ok(res) => {
                PREFER_DOH.store(true, Ordering::Release);
                return Ok(res);
            }
            Err(e) => {
                last_err = format!("{last_err} | {e}");
            }
        }
    }

    Err(last_err)
}

/// Runs an asynchronous live DNS test against `discord.com` using the active provider.
pub fn run_test_async() {
    {
        let Ok(mut st) = test_state_lock().lock() else {
            return;
        };
        if st.testing {
            return;
        }
        st.testing = true;
        st.last_ok = None;
        st.last_result = "Querying discord.com...".into();
    }

    std::thread::spawn(|| {
        let cfg = config::get();
        let servers = parse_dns_server_list(&cfg, false);
        let doh = active_doh_url(&cfg);
        let t0 = Instant::now();
        let res = resolve_hostname_with_servers(
            "discord.com",
            QTYPE_A,
            &servers,
            doh.as_deref(),
            cfg.custom_dns_cache_minutes,
            false,
        );
        let ms = t0.elapsed().as_millis();
        if let Ok(mut st) = test_state_lock().lock() {
            st.testing = false;
            match res {
                Ok((ips, srv)) => {
                    let first = ips
                        .first()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "none".into());
                    st.last_ok = Some(true);
                    st.last_result = format!("discord.com -> {first} via {srv} ({ms} ms)");
                    crate::log_line(&format!("[custom_dns] Test OK: {}", st.last_result));
                }
                Err(e) => {
                    st.last_ok = Some(false);
                    st.last_result = format!("Failed: {e}");
                    crate::log_line(&format!("[custom_dns] Test failed: {e}"));
                }
            }
        }
    });
}

// ============================================================================
// Native `ws2_32` ADDRINFOA Chaining & `getaddrinfo` Detour (+ IAT Fallback)
// ============================================================================

fn should_bypass_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty()
        || h == "localhost"
        || h.ends_with(".local")
        || h.ends_with(".localhost")
        || !h.contains('.')
    {
        return true;
    }
    h.parse::<IpAddr>().is_ok()
}

/// Builds a linked `ADDRINFOA` chain using `ws2_32`'s own `getaddrinfo(..., AI_NUMERICHOST)`
/// so `ws2_32!freeaddrinfo` frees every node natively without hooking `freeaddrinfo`.
unsafe fn build_native_addrinfo_chain(
    orig: FnGetAddrInfo,
    ips: &[IpAddr],
    p_service: *const c_char,
    socktype: c_int,
    protocol: c_int,
) -> *mut ADDRINFOA {
    let mut head: *mut ADDRINFOA = ptr::null_mut();
    let mut tail: *mut ADDRINFOA = ptr::null_mut();

    for &ip in ips.iter().take(8) {
        let Ok(c_ip) = CString::new(ip.to_string()) else {
            continue;
        };
        let hints = ADDRINFOA {
            ai_flags: AI_NUMERICHOST,
            ai_family: if ip.is_ipv6() { AF_INET6 } else { AF_INET },
            ai_socktype: socktype,
            ai_protocol: protocol,
            ai_addrlen: 0,
            ai_canonname: ptr::null_mut(),
            ai_addr: ptr::null_mut(),
            ai_next: ptr::null_mut(),
        };
        let mut sub: *mut ADDRINFOA = ptr::null_mut();
        if orig(c_ip.as_ptr(), p_service, &hints, &mut sub) == 0 && !sub.is_null() {
            if head.is_null() {
                head = sub;
                tail = sub;
            } else {
                (*tail).ai_next = sub;
            }
            while !(*tail).ai_next.is_null() {
                tail = (*tail).ai_next;
            }
        }
    }
    head
}

unsafe extern "system" fn detour_getaddrinfo(
    p_node: *const c_char,
    p_service: *const c_char,
    p_hints: *const ADDRINFOA,
    pp_result: *mut *mut ADDRINFOA,
) -> c_int {
    let orig: FnGetAddrInfo = std::mem::transmute(ORIG_GETADDRINFO.load(Ordering::Acquire));

    if p_node.is_null()
        || pp_result.is_null()
        || crate::is_critical_update_locked()
        || IN_CUSTOM_DNS.with(|c| c.get())
    {
        return orig(p_node, p_service, p_hints, pp_result);
    }

    let cfg = config::get();
    if !cfg.custom_dns_enabled {
        return orig(p_node, p_service, p_hints, pp_result);
    }

    let (flags, family, socktype, protocol) = if !p_hints.is_null() {
        let h = &*p_hints;
        (h.ai_flags, h.ai_family, h.ai_socktype, h.ai_protocol)
    } else {
        (0, AF_UNSPEC, 0, 0)
    };

    if (flags & (AI_NUMERICHOST | AI_PASSIVE)) != 0 {
        return orig(p_node, p_service, p_hints, pp_result);
    }

    let Ok(host) = CStr::from_ptr(p_node).to_str() else {
        return orig(p_node, p_service, p_hints, pp_result);
    };
    if should_bypass_host(host) {
        return orig(p_node, p_service, p_hints, pp_result);
    }

    let want_v6_only = family == AF_INET6;
    let servers = parse_dns_server_list(&cfg, want_v6_only);
    let doh = active_doh_url(&cfg);
    if servers.is_empty() && doh.is_none() {
        if cfg.custom_dns_fallback_system {
            FALLBACK_COUNT.fetch_add(1, Ordering::Relaxed);
            return orig(p_node, p_service, p_hints, pp_result);
        }
        FAILED_COUNT.fetch_add(1, Ordering::Relaxed);
        return WSAHOST_NOT_FOUND;
    }

    IN_CUSTOM_DNS.with(|c| c.set(true));
    let mut resolved_ips: Vec<IpAddr> = Vec::new();
    let mut last_srv = String::new();

    if family == AF_INET || family == AF_UNSPEC {
        if let Ok((ips, srv)) = resolve_hostname_with_servers(
            host,
            QTYPE_A,
            &servers,
            doh.as_deref(),
            cfg.custom_dns_cache_minutes,
            true,
        ) {
            resolved_ips.extend(ips);
            last_srv = srv;
        }
    }
    if family == AF_INET6 || (family == AF_UNSPEC && resolved_ips.is_empty()) {
        let v6_servers = parse_dns_server_list(&cfg, true);
        if let Ok((ips, srv)) = resolve_hostname_with_servers(
            host,
            QTYPE_AAAA,
            &v6_servers,
            doh.as_deref(),
            cfg.custom_dns_cache_minutes,
            true,
        ) {
            resolved_ips.extend(ips);
            if last_srv.is_empty() {
                last_srv = srv;
            }
        }
    }
    IN_CUSTOM_DNS.with(|c| c.set(false));

    if !resolved_ips.is_empty() {
        IN_CUSTOM_DNS.with(|c| c.set(true));
        let chain = build_native_addrinfo_chain(orig, &resolved_ips, p_service, socktype, protocol);
        IN_CUSTOM_DNS.with(|c| c.set(false));
        if !chain.is_null() {
            *pp_result = chain;
            let n = RESOLVED_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 5 {
                crate::log_line(&format!(
                    "[custom_dns] Resolved #{n}: {host} -> {} (via {} / {})",
                    resolved_ips[0],
                    cfg.custom_dns_provider.label(),
                    last_srv
                ));
            }
            return 0;
        }
    }

    if cfg.custom_dns_fallback_system {
        FALLBACK_COUNT.fetch_add(1, Ordering::Relaxed);
        orig(p_node, p_service, p_hints, pp_result)
    } else {
        FAILED_COUNT.fetch_add(1, Ordering::Relaxed);
        WSAHOST_NOT_FOUND
    }
}

/// Fallback PE Import Address Table patch for `ws2_32.dll!getaddrinfo` in the main executable.
#[cfg(windows)]
unsafe fn patch_iat_getaddrinfo(orig_fn: usize, replacement: usize) -> bool {
    let base = GetModuleHandleW(ptr::null()) as usize;
    if base == 0 {
        return false;
    }
    let dos = base as *const u8;
    if *dos != b'M' || *dos.add(1) != b'Z' {
        return false;
    }
    let pe_off = *(dos.add(0x3C) as *const u32) as usize;
    let opt = dos.add(pe_off + 24);
    let magic = *(opt as *const u16);
    if magic != 0x20B {
        return false;
    }
    // Import directory RVA is DataDirectory[1] at optional header + 120
    let imp_rva = *(opt.add(120) as *const u32) as usize;
    if imp_rva == 0 {
        return false;
    }
    let mut desc = (base + imp_rva) as *const u32;
    loop {
        let name_rva = *desc.add(3) as usize;
        let first_thunk = *desc.add(4) as usize;
        if name_rva == 0 || first_thunk == 0 {
            break;
        }
        let dll_cstr = CStr::from_ptr((base + name_rva) as *const c_char);
        if dll_cstr
            .to_str()
            .is_ok_and(|s| s.eq_ignore_ascii_case("ws2_32.dll"))
        {
            let mut slot = (base + first_thunk) as *mut usize;
            while *slot != 0 {
                if *slot == orig_fn {
                    let mut old_prot: u32 = 0;
                    if VirtualProtect(
                        slot as *mut c_void,
                        std::mem::size_of::<usize>(),
                        0x04, // PAGE_READWRITE
                        &mut old_prot,
                    ) != 0
                    {
                        *slot = replacement;
                        let _ = VirtualProtect(
                            slot as *mut c_void,
                            std::mem::size_of::<usize>(),
                            old_prot,
                            &mut old_prot,
                        );
                        return true;
                    }
                }
                slot = slot.add(1);
            }
        }
        desc = desc.add(5);
    }
    false
}

#[cfg(windows)]
pub unsafe fn init() {
    let wname: Vec<u16> = "ws2_32.dll\0".encode_utf16().collect();
    let mut hmod = GetModuleHandleW(wname.as_ptr()) as *mut c_void;
    if hmod.is_null() {
        hmod = LoadLibraryW(wname.as_ptr());
    }
    if hmod.is_null() {
        crate::log_line("[custom_dns] WARN: ws2_32.dll not found");
        return;
    }

    let p_get = GetProcAddress(hmod, b"getaddrinfo\0".as_ptr()) as usize;
    if p_get == 0 {
        crate::log_line("[custom_dns] WARN: getaddrinfo export not found");
        return;
    }

    let storage = HOOK_STORAGE.get_or_init(|| Mutex::new(Vec::new()));
    let mut active = 0u32;
    let mut mode = "none";

    match detour::install_hook(p_get, detour_getaddrinfo as *const () as usize) {
        Ok(hr) => {
            ORIG_GETADDRINFO.store(hr.trampoline, Ordering::Release);
            if let Ok(mut g) = storage.lock() {
                g.push(hr);
            }
            active = 1;
            mode = "inline ws2_32!getaddrinfo";
        }
        Err(e) => {
            ORIG_GETADDRINFO.store(p_get, Ordering::Release);
            if patch_iat_getaddrinfo(p_get, detour_getaddrinfo as *const () as usize) {
                active = 1;
                mode = "IAT ws2_32!getaddrinfo";
            } else {
                crate::log_line(&format!(
                    "[custom_dns] ERROR hooking getaddrinfo ({e}) and IAT fallback failed"
                ));
            }
        }
    }

    HOOKS_ACTIVE.store(active, Ordering::Release);
    let cfg = config::get();
    crate::log_line(&format!(
        "[custom_dns] Ready: {active}/1 hook active ({mode}, enabled={}, provider={}).",
        cfg.custom_dns_enabled,
        cfg.custom_dns_provider.label()
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_query_encode_and_parse_a_response() {
        let q = encode_dns_query(0x1234, "discord.com", QTYPE_A).unwrap();
        assert_eq!(&q[0..2], &[0x12, 0x34]);
        assert_eq!(&q[12..25], b"\x07discord\x03com\x00");

        // Build synthetic DNS response with compression pointer 0xC00C -> 162.159.135.232
        let mut resp = q.clone();
        resp[2] = 0x81; // QR=1, RD=1
        resp[3] = 0x80; // RA=1, RCODE=0
        resp[6] = 0x00;
        resp[7] = 0x01; // ANCOUNT=1
        resp.extend_from_slice(&[
            0xC0, 0x0C, // Name pointer to question
            0x00, 0x01, // Type A
            0x00, 0x01, // Class IN
            0x00, 0x00, 0x01, 0x2C, // TTL = 300
            0x00, 0x04, // RDLENGTH = 4
            162, 159, 135, 232,
        ]);

        let parsed = parse_dns_response(&resp, 0x1234).unwrap();
        assert_eq!(parsed.rcode, 0);
        assert_eq!(parsed.min_ttl, 300);
        assert_eq!(parsed.ips, vec![IpAddr::V4(Ipv4Addr::new(162, 159, 135, 232))]);
    }

    #[test]
    fn bypass_local_and_ip_literals() {
        assert!(should_bypass_host("localhost"));
        assert!(should_bypass_host("127.0.0.1"));
        assert!(should_bypass_host("185.222.222.222"));
        assert!(should_bypass_host("::1"));
        assert!(!should_bypass_host("discord.com"));
        assert!(!should_bypass_host("gateway.discord.gg"));
    }

    #[test]
    fn parses_custom_dns_list() {
        let (p, s) = parse_custom_dns_input("194.242.2.2, 194.242.2.3", false).unwrap();
        assert_eq!(p, "194.242.2.2");
        assert_eq!(s, "194.242.2.3");
        assert!(parse_custom_dns_input("not-an-ip", false).is_err());
    }

    #[test]
    #[ignore]
    fn live_resolve_discord_via_presets() {
        let mut ok_count = 0usize;
        for prov in [
            DnsProvider::DnsSb,
            DnsProvider::Quad9,
            DnsProvider::Mullvad,
            DnsProvider::Cloudflare,
            DnsProvider::Google,
        ] {
            let mut cfg = config::LeetcordConfig::default();
            cfg.custom_dns_provider = prov;
            let servers = parse_dns_server_list(&cfg, false);
            let doh = active_doh_url(&cfg);
            match resolve_hostname_with_servers(
                "discord.com",
                QTYPE_A,
                &servers,
                doh.as_deref(),
                15,
                false,
            ) {
                Ok((ips, srv)) if !ips.is_empty() => {
                    ok_count += 1;
                    println!("PASS {} ({srv}): discord.com -> {}", prov.label(), ips[0]);
                }
                Ok(_) => println!("WARN {}: empty", prov.label()),
                Err(e) => println!("SKIP {} on this network: {e}", prov.label()),
            }
        }
        assert!(ok_count >= 3, "Expected at least 3 preset providers to resolve discord.com, got {ok_count}");
    }
}
