//! Zero-dependency GitHub release update checker via Windows `winhttp.dll`.
//!
//! Checks `https://api.github.com/repos/99f9/leetcord/releases/latest`
//! (with redirect fallback on `github.com/99f9/leetcord/releases/latest` if API rate-limited).
//!
//! Supported release description tags:
//!   - `[short message]`                                -> displayed in the Update UI card & in-app notification
//!   - `{critical}` / `{recommended}` / `{optional}`    -> controls mandatory lock vs recommended vs silent (`{hotfix}` also accepted)

use std::ffi::c_void;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_OWNER: &str = "99f9";
pub const GITHUB_REPO: &str = "leetcord";
pub const GITHUB_REPO_URL: &str = "https://github.com/99f9/leetcord";
pub const GITHUB_RELEASES_URL: &str = "https://github.com/99f9/leetcord/releases/latest";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateImportance {
    /// Mandatory update (`{critical}`): user must update to continue using Leetcord.
    Critical,
    /// Recommended update (`{recommended}`, default): shown in Plugin Hub with Dismiss option.
    Recommended,
    /// Optional / minor hotfix (`{optional}` or `{hotfix}`): completely silent in UI; still available in Updater tab / `LeetcordSetup.exe`.
    Hotfix,
}

impl UpdateImportance {
    pub fn label(self) -> &'static str {
        match self {
            Self::Critical => "CRITICAL",
            Self::Recommended => "RECOMMENDED",
            Self::Hotfix => "OPTIONAL",
        }
    }

    pub fn should_notify_in_app(self) -> bool {
        matches!(self, Self::Recommended | Self::Critical)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    /// Currently running version (e.g. `"v1.0.0"`).
    pub current_version: String,
    /// Latest GitHub release tag (e.g. `"v1.1.0"`).
    pub latest_version: String,
    /// Direct URL to the GitHub release page.
    pub release_url: String,
    /// Direct download URL to `leetcord.exe` asset (if available).
    pub exe_download_url: Option<String>,
    /// Direct download URL to `leetcord_hook.dll` asset (if available).
    pub dll_download_url: Option<String>,
    /// Direct download URL to a `.zip` release asset (only when actually present).
    pub zip_download_url: Option<String>,
    /// Optional short message extracted from `[...]` in the GitHub release description.
    pub message: Option<String>,
    /// Release importance extracted from `{critical}` / `{recommended}` / `{hotfix}`.
    pub importance: UpdateImportance,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseEntry {
    pub tag: String,
    pub title: String,
    pub published_date: String,
    pub html_url: String,
    pub summary: Option<String>,
    pub importance: UpdateImportance,
    pub lines: Vec<String>,
    pub zip_download_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangelogResult {
    Loaded(Vec<ReleaseEntry>),
    NoReleasesYet,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheckResult {
    UpToDate,
    UpdateAvailable(UpdateInfo),
    NoReleaseYet,
    Error(String),
}

pub fn format_tag(v: &str) -> String {
    let trimmed = v.trim();
    if trimmed.starts_with('v') || trimmed.starts_with('V') {
        format!("v{}", &trimmed[1..])
    } else {
        format!("v{trimmed}")
    }
}

pub fn parse_semver(s: &str) -> Option<(u32, u32, u32)> {
    let clean = s.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts
        .next()
        .map(|p| p.parse::<u32>().ok())
        .unwrap_or(Some(0))?;
    let patch = parts
        .next()
        .map(|p| p.parse::<u32>().ok())
        .unwrap_or(Some(0))?;
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut search_from = 0usize;
    while let Some(rel) = json[search_from..].find(&needle) {
        let after_key = search_from + rel + needle.len();
        let rest = json[after_key..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val_part = after_colon.trim_start();
            if let Some(after_quote) = val_part.strip_prefix('"') {
                let mut out = String::new();
                let mut chars = after_quote.chars();
                while let Some(ch) = chars.next() {
                    match ch {
                        '"' => return Some(out),
                        '\\' => {
                            if let Some(esc) = chars.next() {
                                match esc {
                                    '"' => out.push('"'),
                                    '\\' => out.push('\\'),
                                    '/' => out.push('/'),
                                    'n' => out.push('\n'),
                                    'r' => out.push('\r'),
                                    't' => out.push('\t'),
                                    other => out.push(other),
                                }
                            }
                        }
                        other => out.push(other),
                    }
                }
            }
        }
        search_from = after_key;
    }
    None
}

/// Extracts the first short announcement wrapped in `[...]` from a GitHub release `body`,
/// automatically skipping markdown links (`[text](url)`), image embeds (`![alt](url)`),
/// and task checkboxes (`[ ]`, `[x]`).
pub fn extract_release_message(body: &str) -> Option<String> {
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let is_image = i > 0 && bytes[i - 1] == b'!';
            if let Some(rel_close) = body[i + 1..].find(']') {
                let close = i + 1 + rel_close;
                let next_byte = bytes.get(close + 1).copied();
                let is_md_link = matches!(next_byte, Some(b'(') | Some(b'['));
                let inner = &body[i + 1..close];
                let nested = inner.contains('[');
                let trimmed = inner.trim();
                let is_checkbox = trimmed.is_empty()
                    || trimmed.eq_ignore_ascii_case("x")
                    || trimmed == "-";

                if !is_image && !is_md_link && !nested && !is_checkbox {
                    let collapsed: String =
                        trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
                    if collapsed.chars().count() >= 2 {
                        let clipped = if collapsed.chars().count() > 140 {
                            let mut s: String = collapsed.chars().take(137).collect();
                            s.push_str("...");
                            s
                        } else {
                            collapsed
                        };
                        return Some(clipped);
                    }
                }
                i = close + 1;
                continue;
            }
        }
        i += 1;
    }
    None
}

/// Extracts `{critical}`, `{recommended}`, or `{hotfix}` from a GitHub release `body`.
/// Defaults to `UpdateImportance::Recommended` if omitted.
pub fn extract_release_importance(body: &str) -> UpdateImportance {
    let bytes = body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if let Some(rel_close) = body[i + 1..].find('}') {
                let close = i + 1 + rel_close;
                let raw = body[i + 1..close].trim().to_ascii_lowercase();
                let token = raw
                    .strip_prefix("importance:")
                    .or_else(|| raw.strip_prefix("level:"))
                    .unwrap_or(&raw)
                    .trim();
                match token {
                    "critical" | "required" | "mandatory" => return UpdateImportance::Critical,
                    "recommended" | "recommanded" => return UpdateImportance::Recommended,
                    "optional" | "hotfix" | "silent" | "minor" => return UpdateImportance::Hotfix,
                    _ => {}
                }
                i = close + 1;
                continue;
            }
        }
        i += 1;
    }
    UpdateImportance::Recommended
}

fn extract_all_download_urls(json: &str) -> Vec<String> {
    let needle = "\"browser_download_url\"";
    let mut urls = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = json[search_from..].find(needle) {
        let after_key = search_from + rel + needle.len();
        let rest = json[after_key..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val_part = after_colon.trim_start();
            if let Some(after_quote) = val_part.strip_prefix('"') {
                let mut out = String::new();
                let mut chars = after_quote.chars();
                while let Some(ch) = chars.next() {
                    match ch {
                        '"' => {
                            if out.starts_with("https://") {
                                urls.push(out);
                            }
                            break;
                        }
                        '\\' => {
                            if let Some(esc) = chars.next() {
                                out.push(esc);
                            }
                        }
                        other => out.push(other),
                    }
                }
            }
        }
        search_from = after_key;
    }
    urls
}

fn extract_release_asset_urls(
    json: &str,
    raw_tag: &str,
) -> (Option<String>, Option<String>, Option<String>) {
    let urls = extract_all_download_urls(json);
    let exe_url = urls
        .iter()
        .find(|u| u.to_ascii_lowercase().ends_with("/leetcord.exe"))
        .cloned()
        .or_else(|| {
            Some(format!(
                "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{raw_tag}/leetcord.exe"
            ))
        });
    let dll_url = urls
        .iter()
        .find(|u| u.to_ascii_lowercase().ends_with("/leetcord_hook.dll"))
        .cloned()
        .or_else(|| {
            Some(format!(
                "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{raw_tag}/leetcord_hook.dll"
            ))
        });
    let zip_url = urls
        .into_iter()
        .find(|u| u.to_ascii_lowercase().ends_with(".zip"));
    (exe_url, dll_url, zip_url)
}

fn extract_zip_download_url(json: &str) -> Option<String> {
    extract_all_download_urls(json)
        .into_iter()
        .find(|u| u.to_ascii_lowercase().ends_with(".zip"))
}

/// Cleans GitHub release markdown body into scannable plain lines for native GPUI rendering.
pub fn parse_release_body_lines(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in body.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('{') && trimmed.ends_with('}') && trimmed.len() <= 32 {
            continue;
        }
        let clean = trimmed
            .trim_start_matches('#')
            .trim()
            .replace("**", "")
            .replace('`', "");
        if clean.is_empty() || clean == "---" {
            continue;
        }
        out.push(clean);
        if out.len() >= 14 {
            break;
        }
    }
    out
}

/// Splits a top-level JSON array `[ { ... }, { ... } ]` into individual object slices.
fn split_json_array_objects(json: &str) -> Vec<&str> {
    let bytes = json.as_bytes();
    let mut objs = Vec::new();
    let mut i = 0usize;
    let mut in_str = false;
    let mut esc = false;
    let mut depth = 0i32;
    let mut obj_start = None;

    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'{' => {
                    if depth == 0 {
                        obj_start = Some(i);
                    }
                    depth += 1;
                }
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        if let Some(start) = obj_start.take() {
                            objs.push(&json[start..=i]);
                        }
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    objs
}

pub fn parse_github_release_entry(json: &str) -> Option<ReleaseEntry> {
    let tag = extract_json_string(json, "tag_name")?;
    if tag.trim().is_empty() {
        return None;
    }
    let name = extract_json_string(json, "name")
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| format!("Leetcord {}", format_tag(&tag)));
    let published_date = extract_json_string(json, "published_at")
        .or_else(|| extract_json_string(json, "created_at"))
        .map(|s| s.chars().take(10).collect::<String>())
        .unwrap_or_else(|| "Unknown date".into());
    let html_url = extract_json_string(json, "html_url")
        .filter(|u| u.starts_with("https://github.com/"))
        .unwrap_or_else(|| GITHUB_RELEASES_URL.to_string());
    let body = extract_json_string(json, "body").unwrap_or_default();
    let summary = extract_release_message(&body);
    let importance = extract_release_importance(&body);
    let lines = parse_release_body_lines(&body);
    let zip_download_url = extract_zip_download_url(json);
    Some(ReleaseEntry {
        tag: format_tag(&tag),
        title: name,
        published_date,
        html_url,
        summary,
        importance,
        lines,
        zip_download_url,
    })
}

pub fn parse_github_releases_array(json: &str) -> Vec<ReleaseEntry> {
    split_json_array_objects(json)
        .into_iter()
        .filter_map(parse_github_release_entry)
        .collect()
}

pub fn parse_github_release_json(
    json: &str,
) -> Option<(String, String, Option<String>, UpdateImportance)> {
    let tag = extract_json_string(json, "tag_name")?;
    if tag.trim().is_empty() {
        return None;
    }
    let url = extract_json_string(json, "html_url")
        .filter(|u| u.starts_with("https://github.com/"))
        .unwrap_or_else(|| GITHUB_RELEASES_URL.to_string());
    let body = extract_json_string(json, "body");
    let message = body.as_deref().and_then(extract_release_message);
    let importance = body
        .as_deref()
        .map(extract_release_importance)
        .unwrap_or(UpdateImportance::Recommended);
    Some((tag, url, message, importance))
}

pub fn parse_tag_from_redirect_url(url: &str) -> Option<String> {
    let idx = url.find("/releases/tag/")?;
    let tail = &url[idx + "/releases/tag/".len()..];
    let tag = tail.split(['?', '#', '/']).next()?.trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

// ============================================================================
// WinHTTP FFI (zero external crates; built into Windows)
// ============================================================================

#[cfg(windows)]
mod winhttp {
    use super::c_void;

    pub type HINTERNET = *mut c_void;
    pub type BOOL = i32;
    pub type DWORD = u32;
    pub type WORD = u16;

    pub const FALSE: BOOL = 0;
    pub const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: DWORD = 4;
    pub const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: DWORD = 0;
    pub const INTERNET_DEFAULT_HTTPS_PORT: WORD = 443;
    pub const WINHTTP_FLAG_SECURE: DWORD = 0x0080_0000;

    pub const WINHTTP_QUERY_STATUS_CODE: DWORD = 19;
    pub const WINHTTP_QUERY_LOCATION: DWORD = 33;
    pub const WINHTTP_QUERY_FLAG_NUMBER: DWORD = 0x2000_0000;

    pub const WINHTTP_OPTION_DISABLE_FEATURE: DWORD = 63;
    pub const WINHTTP_DISABLE_REDIRECTS: DWORD = 0x0000_0002;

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
        pub fn WinHttpSetOption(
            hInternet: HINTERNET,
            dwOption: DWORD,
            lpBuffer: *const c_void,
            dwBufferLength: DWORD,
        ) -> BOOL;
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

#[cfg(windows)]
fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
struct HttpResponse {
    status: u32,
    location: Option<String>,
    body_bytes: Vec<u8>,
}

impl HttpResponse {
    fn body_str(&self) -> String {
        String::from_utf8_lossy(&self.body_bytes).into_owned()
    }
}

#[cfg(windows)]
fn https_get_bytes(
    host: &str,
    path: &str,
    extra_headers: Option<&str>,
    follow_redirects: bool,
    read_body: bool,
    max_bytes: usize,
) -> Result<HttpResponse, String> {
    use winhttp::*;

    let agent = wide_z(&format!("Leetcord/{APP_VERSION}"));
    let mut session = unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    if session.is_null() {
        session = unsafe {
            WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        };
    }
    if session.is_null() {
        return Err("WinHttpOpen failed".to_string());
    }

    let recv_timeout = if max_bytes > 512 * 1024 { 30_000 } else { 8_000 };
    unsafe {
        WinHttpSetTimeouts(session, 5000, 6000, 6000, recv_timeout);
    }

    let host_w = wide_z(host);
    let conn = unsafe { WinHttpConnect(session, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0) };
    if conn.is_null() {
        unsafe { WinHttpCloseHandle(session) };
        return Err(format!("WinHttpConnect({host}) failed"));
    }

    let verb = wide_z("GET");
    let path_w = wide_z(path);
    let req = unsafe {
        WinHttpOpenRequest(
            conn,
            verb.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    if req.is_null() {
        unsafe {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
        }
        return Err("WinHttpOpenRequest failed".to_string());
    }

    if !follow_redirects {
        let flag = WINHTTP_DISABLE_REDIRECTS;
        unsafe {
            WinHttpSetOption(
                req,
                WINHTTP_OPTION_DISABLE_FEATURE,
                (&flag as *const DWORD) as *const c_void,
                std::mem::size_of::<DWORD>() as DWORD,
            );
        }
    }

    let hdr_w = extra_headers.map(wide_z);
    let (hdr_ptr, hdr_len) = match &hdr_w {
        Some(v) => (v.as_ptr(), (v.len() - 1) as DWORD),
        None => (std::ptr::null(), 0),
    };

    let sent = unsafe {
        WinHttpSendRequest(
            req,
            hdr_ptr,
            hdr_len,
            std::ptr::null_mut(),
            0,
            0,
            0,
        )
    };
    if sent == FALSE {
        unsafe {
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
        }
        return Err("WinHttpSendRequest failed (offline or blocked)".to_string());
    }

    if unsafe { WinHttpReceiveResponse(req, std::ptr::null_mut()) } == FALSE {
        unsafe {
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
        }
        return Err("WinHttpReceiveResponse failed".to_string());
    }

    let mut status: DWORD = 0;
    let mut status_len = std::mem::size_of::<DWORD>() as DWORD;
    unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&mut status as *mut DWORD) as *mut c_void,
            &mut status_len,
            std::ptr::null_mut(),
        );
    }

    // Dynamic 2-step Location query: GitHub signed asset redirects routinely exceed 900+ chars.
    let mut loc_bytes: DWORD = 0;
    unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_LOCATION,
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut loc_bytes,
            std::ptr::null_mut(),
        );
    }
    let location = if loc_bytes > 0 && loc_bytes <= 64 * 1024 {
        let mut loc_buf = vec![0u16; (loc_bytes as usize / 2) + 2];
        let mut actual_bytes = (loc_buf.len() * 2) as DWORD;
        let loc_ok = unsafe {
            WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_LOCATION,
                std::ptr::null(),
                loc_buf.as_mut_ptr() as *mut c_void,
                &mut actual_bytes,
                std::ptr::null_mut(),
            )
        };
        if loc_ok != FALSE && actual_bytes > 0 {
            let chars = (actual_bytes as usize) / 2;
            let s = String::from_utf16_lossy(&loc_buf[..chars.min(loc_buf.len())]);
            Some(s.trim_end_matches('\0').to_string())
        } else {
            None
        }
    } else {
        None
    };

    let mut body_bytes = Vec::new();
    if read_body {
        while body_bytes.len() < max_bytes {
            let mut avail: DWORD = 0;
            if unsafe { WinHttpQueryDataAvailable(req, &mut avail) } == FALSE || avail == 0 {
                break;
            }
            let remaining = max_bytes - body_bytes.len();
            let to_read = (avail as usize).min(32 * 1024).min(remaining);
            if to_read == 0 {
                break;
            }
            let mut chunk = vec![0u8; to_read];
            let mut read_n: DWORD = 0;
            if unsafe {
                WinHttpReadData(
                    req,
                    chunk.as_mut_ptr() as *mut c_void,
                    to_read as DWORD,
                    &mut read_n,
                )
            } == FALSE
                || read_n == 0
            {
                break;
            }
            body_bytes.extend_from_slice(&chunk[..read_n as usize]);
        }
    }

    unsafe {
        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);
    }

    Ok(HttpResponse {
        status,
        location,
        body_bytes,
    })
}

#[cfg(windows)]
fn https_get(
    host: &str,
    path: &str,
    extra_headers: Option<&str>,
    follow_redirects: bool,
    read_body: bool,
) -> Result<HttpResponse, String> {
    https_get_bytes(host, path, extra_headers, follow_redirects, read_body, 512 * 1024)
}

#[cfg(windows)]
fn parse_https_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), path.to_string()))
}

#[cfg(windows)]
fn download_https_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut current = url.to_string();
    for _ in 0..6 {
        let (host, path) = parse_https_url(&current)
            .ok_or_else(|| format!("Invalid HTTPS URL: {current}"))?;
        let resp = https_get_bytes(&host, &path, None, false, true, max_bytes)?;
        if (300..400).contains(&resp.status) {
            if let Some(loc) = resp.location {
                current = if loc.starts_with("https://") {
                    loc
                } else if loc.starts_with('/') {
                    format!("https://{host}{loc}")
                } else {
                    return Err(format!("Unsupported redirect URL: {loc}"));
                };
                continue;
            }
            return Err(format!("HTTP {} redirect without Location header", resp.status));
        }
        if resp.status != 200 {
            return Err(format!("Download failed with HTTP {}", resp.status));
        }
        return Ok(resp.body_bytes);
    }
    Err("Too many redirects while downloading update".into())
}

/// Fetches recent releases from `https://api.github.com/repos/99f9/leetcord/releases`.
#[cfg(windows)]
pub fn fetch_changelog(limit: usize) -> ChangelogResult {
    let api_path = format!(
        "/repos/{GITHUB_OWNER}/{GITHUB_REPO}/releases?per_page={}",
        limit.clamp(1, 12)
    );
    let headers = "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n";
    match https_get("api.github.com", &api_path, Some(headers), true, true) {
        Ok(resp) if resp.status == 200 => {
            let body = resp.body_str();
            let entries = parse_github_releases_array(&body);
            if entries.is_empty() {
                ChangelogResult::NoReleasesYet
            } else {
                ChangelogResult::Loaded(entries)
            }
        }
        Ok(resp) if resp.status == 404 => ChangelogResult::NoReleasesYet,
        Ok(resp) => ChangelogResult::Error(format!("GitHub API returned HTTP {}", resp.status)),
        Err(e) => ChangelogResult::Error(e),
    }
}

/// Checks `https://github.com/99f9/leetcord` for a newer release than `current`.
#[cfg(windows)]
pub fn check_for_update_against(current: &str) -> UpdateCheckResult {
    let api_path = format!("/repos/{GITHUB_OWNER}/{GITHUB_REPO}/releases/latest");
    let headers = "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n";

    let (tag, url, exe_url, dll_url, zip_url, message, importance) =
        match https_get("api.github.com", &api_path, Some(headers), true, true) {
            Ok(resp) if resp.status == 200 => {
                let body = resp.body_str();
                match parse_github_release_json(&body) {
                    Some((t, u, m, imp)) => {
                        let (eu, du, zu) = extract_release_asset_urls(&body, &t);
                        (t, u, eu, du, zu, m, imp)
                    }
                    None => {
                        return UpdateCheckResult::Error(
                            "unexpected GitHub release JSON".to_string(),
                        )
                    }
                }
            }
            Ok(resp) if resp.status == 404 => return UpdateCheckResult::NoReleaseYet,
            Ok(_) | Err(_) => {
                let web_path = format!("/{GITHUB_OWNER}/{GITHUB_REPO}/releases/latest");
                match https_get("github.com", &web_path, None, false, false) {
                    Ok(resp) if (300..400).contains(&resp.status) => {
                        if let Some(loc) = resp.location {
                            if let Some(tag) = parse_tag_from_redirect_url(&loc) {
                                let eu = Some(format!(
                                    "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{tag}/leetcord.exe"
                                ));
                                let du = Some(format!(
                                    "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{tag}/leetcord_hook.dll"
                                ));
                                (tag, loc, eu, du, None, None, UpdateImportance::Recommended)
                            } else {
                                return UpdateCheckResult::NoReleaseYet;
                            }
                        } else {
                            return UpdateCheckResult::NoReleaseYet;
                        }
                    }
                    Ok(resp) if resp.status == 404 => return UpdateCheckResult::NoReleaseYet,
                    Ok(resp) => {
                        return UpdateCheckResult::Error(format!(
                            "GitHub returned HTTP {}",
                            resp.status
                        ))
                    }
                    Err(e) => return UpdateCheckResult::Error(e),
                }
            }
        };

    if is_newer_version(current, &tag) {
        UpdateCheckResult::UpdateAvailable(UpdateInfo {
            current_version: format_tag(current),
            latest_version: format_tag(&tag),
            release_url: url,
            exe_download_url: exe_url,
            dll_download_url: dll_url,
            zip_download_url: zip_url,
            message,
            importance,
        })
    } else {
        UpdateCheckResult::UpToDate
    }
}

#[cfg(windows)]
pub fn check_for_update() -> UpdateCheckResult {
    check_for_update_against(APP_VERSION)
}

fn find_file_recursive(dir: &std::path::Path, filename: &str) -> Option<std::path::PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() {
            if p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(filename))
            {
                return Some(p);
            }
        } else if p.is_dir() {
            if let Some(found) = find_file_recursive(&p, filename) {
                return Some(found);
            }
        }
    }
    None
}

fn has_pe_header(path: &std::path::Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 2];
    use std::io::Read;
    f.read_exact(&mut magic).is_ok() && &magic == b"MZ"
}

/// Removes unlocked `leetcord_hook.dll.old*` and `leetcord.exe.old*` backups.
pub fn cleanup_old_backups(install_dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(install_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("leetcord_hook.dll.old") || lower.starts_with("leetcord.exe.old") {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// Atomically replaces a potentially running/loaded Windows PE binary by renaming the
/// existing file to a unique `.old.<ts>` backup before copying and size-verifying the new binary.
fn replace_binary_safely(
    src: &std::path::Path,
    dst: &std::path::Path,
    unique_id: u128,
) -> Result<u64, String> {
    let expected_len = std::fs::metadata(src)
        .map_err(|e| format!("Missing staged file {}: {e}", src.display()))?
        .len();
    if expected_len == 0 || !has_pe_header(src) {
        return Err(format!("Invalid staged PE binary: {}", src.display()));
    }

    let mut moved_backup: Option<std::path::PathBuf> = None;
    if dst.exists() {
        let file_name = dst
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("binary");
        let parent = dst.parent().unwrap_or_else(|| std::path::Path::new("."));
        let mut candidate = parent.join(format!("{file_name}.old.{unique_id}"));
        let mut attempt = 0u32;
        while candidate.exists() && attempt < 32 {
            attempt += 1;
            candidate = parent.join(format!("{file_name}.old.{unique_id}_{attempt}"));
        }
        std::fs::rename(dst, &candidate).map_err(|e| {
            format!(
                "Cannot move locked {} (re-run LeetcordSetup.exe as Update): {e}",
                file_name
            )
        })?;
        moved_backup = Some(candidate);
    }

    match std::fs::copy(src, dst) {
        Ok(copied) if copied == expected_len => Ok(copied),
        Ok(copied) => {
            let _ = std::fs::remove_file(dst);
            if let Some(bak) = moved_backup {
                let _ = std::fs::rename(&bak, dst);
            }
            Err(format!(
                "Incomplete copy for {} ({copied}/{expected_len} bytes)",
                dst.display()
            ))
        }
        Err(e) => {
            if let Some(bak) = moved_backup {
                let _ = std::fs::rename(&bak, dst);
            }
            Err(format!("Failed writing {}: {e}", dst.display()))
        }
    }
}

/// Downloads the latest release binaries (`leetcord.exe` + `leetcord_hook.dll`, or `.zip` fallback)
/// via WinHTTP into `<install_dir>\pending_update\`.
#[cfg(windows)]
pub fn stage_update_assets(
    exe_url: Option<&str>,
    dll_url: Option<&str>,
    zip_url: Option<&str>,
    latest_version: &str,
    install_dir: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let stage_dir = install_dir.join("pending_update");
    if stage_dir.exists() {
        let _ = std::fs::remove_dir_all(&stage_dir);
    }
    std::fs::create_dir_all(&stage_dir)
        .map_err(|e| format!("Failed creating pending_update dir: {e}"))?;

    // 1. Primary path: direct `leetcord.exe` + `leetcord_hook.dll` assets on the GitHub Release
    let tag = format_tag(latest_version);
    let fallback_exe = format!(
        "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{tag}/leetcord.exe"
    );
    let fallback_dll = format!(
        "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{tag}/leetcord_hook.dll"
    );
    let resolved_exe_url = exe_url.unwrap_or(&fallback_exe);
    let resolved_dll_url = dll_url.unwrap_or(&fallback_dll);

    let direct_err = match (
        download_https_bytes(resolved_exe_url, 32 * 1024 * 1024),
        download_https_bytes(resolved_dll_url, 32 * 1024 * 1024),
    ) {
        (Ok(exe_bytes), Ok(dll_bytes)) => {
            if exe_bytes.len() > 256
                && &exe_bytes[0..2] == b"MZ"
                && dll_bytes.len() > 256
                && &dll_bytes[0..2] == b"MZ"
            {
                std::fs::write(stage_dir.join("leetcord.exe"), &exe_bytes)
                    .map_err(|e| format!("Stage write exe failed: {e}"))?;
                std::fs::write(stage_dir.join("leetcord_hook.dll"), &dll_bytes)
                    .map_err(|e| format!("Stage write dll failed: {e}"))?;
                let _ = std::fs::write(stage_dir.join("version.txt"), latest_version.as_bytes());
                return Ok(stage_dir);
            }
            "Downloaded leetcord.exe / leetcord_hook.dll failed PE validation".to_string()
        }
        (Err(e), _) => format!("leetcord.exe: {e}"),
        (_, Err(e)) => format!("leetcord_hook.dll: {e}"),
    };

    // 2. Fallback: `.zip` release archive (only when the release actually has one)
    let Some(zip_url) = zip_url else {
        return Err(direct_err);
    };
    let bytes = download_https_bytes(zip_url, 32 * 1024 * 1024)
        .map_err(|zip_err| format!("{direct_err}; zip fallback: {zip_err}"))?;
    if bytes.len() < 4 || &bytes[0..2] != b"PK" {
        return Err(format!("{direct_err}; zip fallback invalid archive"));
    }

    let extract_dir = stage_dir.join("extracted");
    std::fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Failed creating pending_update/extracted dir: {e}"))?;

    let zip_path = stage_dir.join("release.zip");
    std::fs::write(&zip_path, &bytes)
        .map_err(|e| format!("Failed saving update archive: {e}"))?;

    let zip_esc = zip_path.to_string_lossy().replace('\'', "''");
    let ext_esc = extract_dir.to_string_lossy().replace('\'', "''");
    let ps_cmd = format!(
        "$ErrorActionPreference='Stop'; \
         try {{ \
           Add-Type -AssemblyName System.IO.Compression.FileSystem; \
           [System.IO.Compression.ZipFile]::ExtractToDirectory('{zip_esc}', '{ext_esc}') \
         }} catch {{ \
           Expand-Archive -LiteralPath '{zip_esc}' -DestinationPath '{ext_esc}' -Force \
         }}"
    );
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &ps_cmd,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed launching PowerShell extractor: {e}"))?;
    let _ = std::fs::remove_file(&zip_path);

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("exit={:?}", output.status.code())
        } else {
            stderr.lines().next().unwrap_or("extract error").to_string()
        };
        return Err(format!("ZIP extraction failed: {detail}"));
    }

    let exe_src = find_file_recursive(&extract_dir, "leetcord.exe")
        .ok_or_else(|| "Release archive missing leetcord.exe".to_string())?;
    let dll_src = find_file_recursive(&extract_dir, "leetcord_hook.dll")
        .ok_or_else(|| "Release archive missing leetcord_hook.dll".to_string())?;

    if !has_pe_header(&exe_src) || !has_pe_header(&dll_src) {
        return Err("Extracted release binaries are corrupted (invalid PE header)".into());
    }

    std::fs::copy(&exe_src, stage_dir.join("leetcord.exe"))
        .map_err(|e| format!("Stage copy exe failed: {e}"))?;
    std::fs::copy(&dll_src, stage_dir.join("leetcord_hook.dll"))
        .map_err(|e| format!("Stage copy dll failed: {e}"))?;
    let _ = std::fs::write(stage_dir.join("version.txt"), latest_version.as_bytes());
    let _ = std::fs::remove_dir_all(&extract_dir);
    Ok(stage_dir)
}

pub fn staged_update_version(install_dir: &std::path::Path) -> Option<String> {
    let stage = install_dir.join("pending_update");
    if stage.join("leetcord_hook.dll").exists() && stage.join("leetcord.exe").exists() {
        std::fs::read_to_string(stage.join("version.txt"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    } else {
        None
    }
}

/// Returns the version already swapped onto disk by the background watcher (awaiting Discord restart),
/// if newer than `current_ver`.
pub fn applied_update_version(install_dir: &std::path::Path, current_ver: &str) -> Option<String> {
    let marker = install_dir.join("applied_update.txt");
    let ver = std::fs::read_to_string(&marker)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    if is_newer_version(current_ver, &ver) {
        Some(ver)
    } else {
        let _ = std::fs::remove_file(&marker);
        None
    }
}

/// Outcome of applying a staged 1-click update directly in pure Rust.
#[derive(Clone, Debug)]
pub struct ApplyUpdateReport {
    pub version: String,
    pub exe_bytes: u64,
    pub dll_bytes: u64,
    pub watcher_restarted: bool,
}

/// Applies `<install_dir>\pending_update\` directly in pure Rust (zero PowerShell needed
/// for file replacement), preserving `leetcord_config.ini`, `leetcord_msglog_store.txt`,
/// `backups/`, and `plugins/`.
#[cfg(windows)]
pub fn apply_staged_update(
    install_dir: &std::path::Path,
    restart_watcher: bool,
) -> Result<ApplyUpdateReport, String> {
    use std::os::windows::process::CommandExt;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let stage = install_dir.join("pending_update");
    let staged_exe = stage.join("leetcord.exe");
    let staged_dll = stage.join("leetcord_hook.dll");
    if !staged_exe.is_file() || !staged_dll.is_file() {
        return Err("No staged update found in pending_update".into());
    }

    let version = std::fs::read_to_string(stage.join("version.txt"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "latest".to_string());

    let unique_id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(1);

    // 1. Atomically replace hook DLL & watcher EXE with PE + byte-size verification
    let dll_dst = install_dir.join("leetcord_hook.dll");
    let dll_bytes = replace_binary_safely(&staged_dll, &dll_dst, unique_id)?;

    let exe_dst = install_dir.join("leetcord.exe");
    let exe_bytes = replace_binary_safely(&staged_exe, &exe_dst, unique_id)?;

    // 2. Both binaries verified on disk -> record applied version, clean up staging & old backups
    let _ = std::fs::write(install_dir.join("applied_update.txt"), version.as_bytes());
    let _ = std::fs::remove_dir_all(&stage);
    cleanup_old_backups(install_dir);

    let mut watcher_restarted = false;
    if restart_watcher {
        let flag = install_dir.join("restart_watcher.flag");
        let _ = std::fs::write(&flag, &version);
        for _ in 0..14 {
            std::thread::sleep(Duration::from_millis(150));
            if !flag.exists() {
                watcher_restarted = true;
                break;
            }
        }
        if !watcher_restarted {
            let _ = std::fs::remove_file(&flag);
            let _ = std::process::Command::new("taskkill.exe")
                .args(["/F", "/IM", "leetcord.exe"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            std::thread::sleep(Duration::from_millis(200));
            if std::process::Command::new(&exe_dst)
                .arg("--watch")
                .current_dir(install_dir)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .is_ok()
            {
                watcher_restarted = true;
            }
        }
    }

    Ok(ApplyUpdateReport {
        version,
        exe_bytes,
        dll_bytes,
        watcher_restarted,
    })
}

/// Applies `<install_dir>\pending_update\` directly in pure Rust first (verifying PE + sizes),
/// then spawns a `CREATE_NO_WINDOW` restart handoff that closes `discord_pid` and relaunches `leetcord.exe`.
#[cfg(windows)]
pub fn apply_staged_update_and_restart(
    install_dir: &std::path::Path,
    discord_pid: u32,
) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let stage = install_dir.join("pending_update");
    if stage.join("leetcord.exe").is_file() && stage.join("leetcord_hook.dll").is_file() {
        let report = apply_staged_update(install_dir, true)?;
        crate::log_line(&format!(
            "[updater] Verified {} on disk (dll={}B, exe={}B, watcher_restarted={})",
            report.version, report.dll_bytes, report.exe_bytes, report.watcher_restarted
        ));
    } else if let Some(applied_ver) = applied_update_version(install_dir, APP_VERSION) {
        crate::log_line(&format!(
            "[updater] {applied_ver} already applied on disk by watcher; restarting Discord..."
        ));
    } else {
        return Err("No staged update found in pending_update".into());
    }

    let inst_esc = install_dir.to_string_lossy().replace('\'', "''");
    let discord_exe_arg = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().replace('\'', "''"))
        .unwrap_or_default();
    let launch_stmt = if !discord_exe_arg.is_empty() {
        format!(
            "Start-Process -FilePath $exe -ArgumentList @('--discord','{discord_exe_arg}') -WorkingDirectory '{inst_esc}'"
        )
    } else {
        format!("Start-Process -FilePath $exe -WorkingDirectory '{inst_esc}'")
    };
    let script = format!(
        "$ErrorActionPreference='SilentlyContinue'; \
         Start-Sleep -Milliseconds 400; \
         Stop-Process -Id {pid} -Force; \
         Start-Sleep -Milliseconds 700; \
         $exe = Join-Path '{inst}' 'leetcord.exe'; \
         if (Test-Path $exe) {{ {launch} }}",
        pid = discord_pid,
        inst = inst_esc,
        launch = launch_stmt,
    );

    std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Failed launching Discord restart handoff: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_and_tags() {
        assert!(is_newer_version("1.0.0", "v1.1.0"));
        assert!(!is_newer_version("1.0.0", "v1.0.0"));
        assert_eq!(
            extract_release_importance("{critical}\n[Must update]"),
            UpdateImportance::Critical
        );
        assert_eq!(
            extract_release_importance("{recommanded} [Fixes]"),
            UpdateImportance::Recommended
        );
        assert_eq!(
            extract_release_importance("{hotfix} [Quiet fix]"),
            UpdateImportance::Hotfix
        );
        assert_eq!(
            extract_release_importance("{optional} [Small tweak]"),
            UpdateImportance::Hotfix
        );
        assert!(!UpdateImportance::Hotfix.should_notify_in_app());
        assert!(UpdateImportance::Recommended.should_notify_in_app());
        assert!(UpdateImportance::Critical.should_notify_in_app());
        assert_eq!(
            extract_release_importance("No tag"),
            UpdateImportance::Recommended
        );
    }

    #[test]
    fn release_json_and_message() {
        let json = r#"{
            "tag_name": "v1.2.0",
            "html_url": "https://github.com/99f9/leetcord/releases/tag/v1.2.0",
            "body": "{recommended}\r\n- [x] Done\r\nSee [repo](https://github.com/99f9/leetcord)\r\n[Canary 2.0 support & lock-free audio!]"
        }"#;
        let (tag, url, msg, imp) = parse_github_release_json(json).unwrap();
        assert_eq!(tag, "v1.2.0");
        assert_eq!(url, "https://github.com/99f9/leetcord/releases/tag/v1.2.0");
        assert_eq!(msg.as_deref(), Some("Canary 2.0 support & lock-free audio!"));
        assert_eq!(imp, UpdateImportance::Recommended);
    }

    #[test]
    fn releases_array_parser_extracts_changelog() {
        let json = r#"[
            {
                "tag_name": "v1.1.0",
                "name": "Leetcord v1.1.0",
                "published_at": "2026-12-15T12:00:00Z",
                "html_url": "https://github.com/99f9/leetcord/releases/tag/v1.1.0",
                "body": "{recommended}\n[New Control Plane UI]\n- Added Home, Themes, Changelog & Updater\n- Removed placeholder plugins",
                "assets": [{"browser_download_url": "https://github.com/99f9/leetcord/releases/download/v1.1.0/Leetcord-v1.1.0-win64.zip"}]
            }
        ]"#;
        let list = parse_github_releases_array(json);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].tag, "v1.1.0");
        assert_eq!(list[0].published_date, "2026-12-15");
        assert_eq!(list[0].summary.as_deref(), Some("New Control Plane UI"));
        assert!(list[0].lines.iter().any(|l| l.contains("Home, Themes")));
        assert!(list[0]
            .zip_download_url
            .as_deref()
            .unwrap()
            .ends_with(".zip"));
    }

    #[test]
    fn apply_staged_update_swaps_pe_and_preserves_config() {
        let root = std::env::temp_dir().join(format!(
            "leetcord_updater_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let stage = root.join("pending_update");
        std::fs::create_dir_all(&stage).unwrap();

        let old_dll = b"MZ_OLD_DLL_PAYLOAD";
        let old_exe = b"MZ_OLD_EXE_PAYLOAD";
        let new_dll = b"MZ_NEW_DLL_PAYLOAD_V2";
        let new_exe = b"MZ_NEW_EXE_PAYLOAD_V2";
        let cfg_data = b"ui_font = JetBrains Mono\nstereo_enabled = true\n";

        std::fs::write(root.join("leetcord_hook.dll"), old_dll).unwrap();
        std::fs::write(root.join("leetcord.exe"), old_exe).unwrap();
        std::fs::write(root.join("leetcord_config.ini"), cfg_data).unwrap();
        std::fs::write(stage.join("leetcord_hook.dll"), new_dll).unwrap();
        std::fs::write(stage.join("leetcord.exe"), new_exe).unwrap();
        std::fs::write(stage.join("version.txt"), "v1.1.0").unwrap();

        let report = apply_staged_update(&root, false).unwrap();
        assert_eq!(report.version, "v1.1.0");
        assert_eq!(report.dll_bytes, new_dll.len() as u64);
        assert_eq!(report.exe_bytes, new_exe.len() as u64);
        assert_eq!(std::fs::read(root.join("leetcord_hook.dll")).unwrap(), new_dll);
        assert_eq!(std::fs::read(root.join("leetcord.exe")).unwrap(), new_exe);
        assert_eq!(std::fs::read(root.join("leetcord_config.ini")).unwrap(), cfg_data);
        assert!(!stage.exists());

        cleanup_old_backups(&root);
        let leftover_old = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".old."));
        assert!(!leftover_old);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_release_assets_prefers_direct_pe_and_omits_fake_zip() {
        let json = r#"{
            "tag_name": "v1.0.2",
            "assets": [
                {"browser_download_url": "https://github.com/99f9/Leetcord/releases/download/v1.0.2/leetcord.exe"},
                {"browser_download_url": "https://github.com/99f9/Leetcord/releases/download/v1.0.2/LeetcordSetup.exe"},
                {"browser_download_url": "https://github.com/99f9/Leetcord/releases/download/v1.0.2/leetcord_hook.dll"}
            ]
        }"#;
        let (eu, du, zu) = extract_release_asset_urls(json, "v1.0.2");
        assert_eq!(
            eu.as_deref(),
            Some("https://github.com/99f9/Leetcord/releases/download/v1.0.2/leetcord.exe")
        );
        assert_eq!(
            du.as_deref(),
            Some("https://github.com/99f9/Leetcord/releases/download/v1.0.2/leetcord_hook.dll")
        );
        assert_eq!(zu, None);
    }

    #[test]
    #[ignore]
    fn live_stage_latest_github_release_assets() {
        let root = std::env::temp_dir().join(format!(
            "leetcord_live_stage_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        match check_for_update_against("0.0.1") {
            UpdateCheckResult::UpdateAvailable(info) => {
                let staged = stage_update_assets(
                    info.exe_download_url.as_deref(),
                    info.dll_download_url.as_deref(),
                    info.zip_download_url.as_deref(),
                    &info.latest_version,
                    &root,
                )
                .expect("live stage_update_assets must follow GitHub 302 redirect and download PE pair");
                assert!(has_pe_header(&staged.join("leetcord.exe")));
                assert!(has_pe_header(&staged.join("leetcord_hook.dll")));
                println!(
                    "PASS live auto-update stage {}: exe={}B dll={}B",
                    info.latest_version,
                    std::fs::metadata(staged.join("leetcord.exe")).unwrap().len(),
                    std::fs::metadata(staged.join("leetcord_hook.dll")).unwrap().len(),
                );
            }
            other => panic!("Expected UpdateAvailable against 0.0.1, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
