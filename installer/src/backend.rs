//! Native Windows backend for Leetcord Setup.
//!
//! Performs live Discord Project Phoenix build detection, running process inspection,
//! lock-safe binary deployment (`.old.<ts>` rotation), offline offset verification,
//! HKCU auto-start registration, COM Start Menu `.lnk` creation, GitHub release update
//! fallback via WinHTTP, and clean uninstallation without ever patching Discord on disk.

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::webview2::{to_wide, BOOL, GUID, HKEY, HRESULT, HWND};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const HKEY_CURRENT_USER: HKEY = 0x8000_0001usize as HKEY;
const KEY_READ: u32 = 0x20019;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_SZ: u32 = 1;
const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const PROCESS_TERMINATE: u32 = 0x0001;
const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;
const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Leetcord";

const BIF_RETURNONLYFSDIRS: u32 = 0x0001;
const BIF_NEWDIALOGSTYLE: u32 = 0x0040;
const CLSCTX_INPROC_SERVER: u32 = 1;

// CLSID_ShellLink: 00021401-0000-0000-C000-000000000046
const CLSID_SHELL_LINK: GUID = GUID {
    data1: 0x0002_1401,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
// IID_IShellLinkW: 000214F9-0000-0000-C000-000000000046
const IID_ISHELL_LINK_W: GUID = GUID {
    data1: 0x0002_14F9,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
// IID_IPersistFile: 0000010b-0000-0000-C000-000000000046
const IID_IPERSIST_FILE: GUID = GUID {
    data1: 0x0000_010B,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

#[repr(C)]
struct PROCESSENTRY32W {
    dwSize: u32,
    cntUsage: u32,
    th32ProcessID: u32,
    th32DefaultHeapID: usize,
    th32ModuleID: u32,
    cntThreads: u32,
    th32ParentProcessID: u32,
    pcPriClassBase: i32,
    dwFlags: u32,
    szExeFile: [u16; 260],
}

#[repr(C)]
struct BROWSEINFOW {
    hwndOwner: HWND,
    pidlRoot: *const c_void,
    pszDisplayName: *mut u16,
    lpszTitle: *const u16,
    ulFlags: u32,
    lpfn: *const c_void,
    lParam: isize,
    iImage: i32,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(dwFlags: u32, th32ProcessID: u32) -> *mut c_void;
    fn Process32FirstW(hSnapshot: *mut c_void, lppe: *mut PROCESSENTRY32W) -> BOOL;
    fn Process32NextW(hSnapshot: *mut c_void, lppe: *mut PROCESSENTRY32W) -> BOOL;
    fn OpenProcess(dwDesiredAccess: u32, bInheritHandle: BOOL, dwProcessId: u32) -> *mut c_void;
    fn QueryFullProcessImageNameW(
        hProcess: *mut c_void,
        dwFlags: u32,
        lpExeName: *mut u16,
        lpdwSize: *mut u32,
    ) -> BOOL;
    fn TerminateProcess(hProcess: *mut c_void, uExitCode: u32) -> BOOL;
    fn CloseHandle(hObject: *mut c_void) -> BOOL;
    fn GetCurrentProcessId() -> u32;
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
    fn RegCreateKeyExW(
        hKey: HKEY,
        lpSubKey: *const u16,
        Reserved: u32,
        lpClass: *const u16,
        dwOptions: u32,
        samDesired: u32,
        lpSecurityAttributes: *const c_void,
        phkResult: *mut HKEY,
        lpdwDisposition: *mut u32,
    ) -> i32;
    fn RegQueryValueExW(
        hKey: HKEY,
        lpValueName: *const u16,
        lpReserved: *mut u32,
        lpType: *mut u32,
        lpData: *mut u8,
        lpcbData: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        hKey: HKEY,
        lpValueName: *const u16,
        Reserved: u32,
        dwType: u32,
        lpData: *const u8,
        cbData: u32,
    ) -> i32;
    fn RegDeleteValueW(hKey: HKEY, lpValueName: *const u16) -> i32;
    fn RegCloseKey(hKey: HKEY) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoCreateInstance(
        rclsid: *const GUID,
        pUnkOuter: *mut c_void,
        dwClsContext: u32,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT;
    fn CoTaskMemFree(pv: *mut c_void);
}

#[link(name = "shell32")]
extern "system" {
    fn SHBrowseForFolderW(lpbi: *mut BROWSEINFOW) -> *mut c_void;
    fn SHGetPathFromIDListW(pidl: *const c_void, pszPath: *mut u16) -> BOOL;
}

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        pszAgentW: *const u16,
        dwAccessType: u32,
        pszProxyW: *const u16,
        pszProxyBypassW: *const u16,
        dwFlags: u32,
    ) -> *mut c_void;
    fn WinHttpConnect(
        hSession: *mut c_void,
        pswzServerName: *const u16,
        nServerPort: u16,
        dwReserved: u32,
    ) -> *mut c_void;
    fn WinHttpOpenRequest(
        hConnect: *mut c_void,
        pwszVerb: *const u16,
        pwszObjectName: *const u16,
        pwszVersion: *const u16,
        pwszReferrer: *const u16,
        ppwszAcceptTypes: *const *const u16,
        dwFlags: u32,
    ) -> *mut c_void;
    fn WinHttpSetOption(
        hInternet: *mut c_void,
        dwOption: u32,
        lpBuffer: *const c_void,
        dwBufferLength: u32,
    ) -> BOOL;
    fn WinHttpAddRequestHeaders(
        hRequest: *mut c_void,
        lpszHeaders: *const u16,
        dwHeadersLength: u32,
        dwModifiers: u32,
    ) -> BOOL;
    fn WinHttpSendRequest(
        hRequest: *mut c_void,
        lpszHeaders: *const u16,
        dwHeadersLength: u32,
        lpOptional: *const c_void,
        dwOptionalLength: u32,
        dwTotalLength: u32,
        dwContext: usize,
    ) -> BOOL;
    fn WinHttpReceiveResponse(hRequest: *mut c_void, lpReserved: *mut c_void) -> BOOL;
    fn WinHttpQueryHeaders(
        hRequest: *mut c_void,
        dwInfoLevel: u32,
        pwszName: *const u16,
        lpBuffer: *mut c_void,
        lpdwBufferLength: *mut u32,
        lpdwIndex: *mut u32,
    ) -> BOOL;
    fn WinHttpQueryDataAvailable(hRequest: *mut c_void, lpdwNumberOfBytesAvailable: *mut u32) -> BOOL;
    fn WinHttpReadData(
        hRequest: *mut c_void,
        lpBuffer: *mut c_void,
        dwNumberOfBytesToRead: u32,
        lpdwNumberOfBytesRead: *mut u32,
    ) -> BOOL;
    fn WinHttpCloseHandle(hInternet: *mut c_void) -> BOOL;
}

const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
const WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS: u32 = 2;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
const GITHUB_LATEST_API: &str = "https://api.github.com/repos/99f9/leetcord/releases/latest";
const GITHUB_LATEST_EXE_URL: &str =
    "https://github.com/99f9/leetcord/releases/latest/download/leetcord.exe";
const GITHUB_LATEST_DLL_URL: &str =
    "https://github.com/99f9/leetcord/releases/latest/download/leetcord_hook.dll";

/* =========================================================================
   MINIMAL ZERO-DEP JSON HELPERS
   ========================================================================= */

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r#"\\"#),
            '\n' => out.push_str(r#"\n"#),
            '\r' => out.push_str(r#"\r"#),
            '\t' => out.push_str(r#"\t"#),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

fn find_json_key<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let rest = &json[pos + needle.len()..];
    let colon = rest.find(':')?;
    Some(rest[colon + 1..].trim_start())
}

pub fn json_get_str(json: &str, key: &str) -> Option<String> {
    let rest = find_json_key(json, key)?;
    if !rest.starts_with('"') {
        return None;
    }
    let mut chars = rest[1..].chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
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
    None
}

pub fn json_get_bool(json: &str, key: &str) -> Option<bool> {
    let rest = find_json_key(json, key)?;
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

pub fn json_get_i32(json: &str, key: &str) -> Option<i32> {
    let rest = find_json_key(json, key)?;
    let num: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    num.parse::<i32>().ok()
}

pub fn json_get_str_array(json: &str, key: &str) -> Vec<String> {
    let Some(rest) = find_json_key(json, key) else {
        return Vec::new();
    };
    if !rest.starts_with('[') {
        return Vec::new();
    }
    let Some(end) = rest.find(']') else {
        return Vec::new();
    };
    let inner = &rest[1..end];
    let mut out = Vec::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut s = String::new();
            while let Some(ch) = chars.next() {
                if ch == '"' {
                    break;
                }
                if ch == '\\' {
                    if let Some(esc) = chars.next() {
                        s.push(esc);
                    }
                } else {
                    s.push(ch);
                }
            }
            if !s.is_empty() {
                out.push(s);
            }
        }
    }
    out
}

/* =========================================================================
   PROCESS & DISCORD PHOENIX SCANNING
   ========================================================================= */

#[derive(Clone, Debug)]
struct RunningProc {
    pid: u32,
    exe_name: String,
    full_path: String,
}

#[derive(Clone, Debug)]
pub struct DetectedBuild {
    pub id: &'static str,
    pub found: bool,
    pub version: String,
    pub exe_path: Option<PathBuf>,
    pub running: bool,
    pub pid: u32,
}

fn list_running_processes() -> Vec<RunningProc> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let end = pe
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..end]);
                let lower = name.to_ascii_lowercase();
                if lower == "discord.exe"
                    || lower == "discordcanary.exe"
                    || lower == "discordptb.exe"
                    || lower == "leetcord.exe"
                {
                    let mut full_path = String::new();
                    let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pe.th32ProcessID);
                    if !hp.is_null() {
                        let mut buf = [0u16; 1024];
                        let mut sz = buf.len() as u32;
                        if QueryFullProcessImageNameW(hp, 0, buf.as_mut_ptr(), &mut sz) != 0 {
                            full_path = String::from_utf16_lossy(&buf[..sz as usize]);
                        }
                        CloseHandle(hp);
                    }
                    out.push(RunningProc {
                        pid: pe.th32ProcessID,
                        exe_name: name,
                        full_path,
                    });
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    out
}

fn parse_phoenix_ver(name: &str) -> Vec<u64> {
    name.trim_start_matches("phoenix-")
        .split('.')
        .map(|p| p.parse::<u64>().unwrap_or(0))
        .collect()
}

pub fn scan_discord_builds() -> Vec<DetectedBuild> {
    let procs = list_running_processes();
    let local = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(r"C:\Users\Public"));

    let specs = [
        ("stable", "Discord", "Discord.exe"),
        ("canary", "DiscordCanary", "DiscordCanary.exe"),
        ("ptb", "DiscordPTB", "DiscordPTB.exe"),
    ];

    let mut builds = Vec::new();

    for (id, dir_name, exe_name) in specs {
        let root = local.join(dir_name);
        let mut phoenix_dirs: Vec<(Vec<u64>, String, PathBuf)> = Vec::new();
        if let Ok(rd) = fs::read_dir(&root) {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_dir() {
                    continue;
                }
                let fname = ent.file_name().to_string_lossy().to_string();
                if !fname.to_ascii_lowercase().starts_with("phoenix-") {
                    continue;
                }
                let exe = p.join(exe_name);
                if exe.is_file() {
                    phoenix_dirs.push((parse_phoenix_ver(&fname), fname, exe));
                }
            }
        }
        phoenix_dirs.sort_by(|a, b| b.0.cmp(&a.0));

        if let Some((_, ver, exe)) = phoenix_dirs.into_iter().next() {
            let prefix = root.join("phoenix-").to_string_lossy().to_ascii_lowercase();
            let exe_lower = exe_name.to_ascii_lowercase();
            let matched = procs.iter().find(|pr| {
                pr.exe_name.to_ascii_lowercase() == exe_lower
                    && pr.full_path.to_ascii_lowercase().starts_with(&prefix)
            });
            builds.push(DetectedBuild {
                id,
                found: true,
                version: ver,
                exe_path: Some(exe),
                running: matched.is_some(),
                pid: matched.map(|m| m.pid).unwrap_or(0),
            });
        } else {
            builds.push(DetectedBuild {
                id,
                found: false,
                version: String::new(),
                exe_path: None,
                running: false,
                pid: 0,
            });
        }
    }

    // Legacy Beta candidates
    let mut beta_candidates = vec![
        local.join(r"DiscordPhoenix\app\Discord.exe"),
        local.join(r"DiscordPhoenix\Discord.exe"),
    ];
    if let Ok(cur) = std::env::current_exe() {
        if let Some(d1) = cur.parent() {
            beta_candidates.push(d1.join(r"app\Discord.exe"));
            if let Some(d2) = d1.parent() {
                beta_candidates.push(d2.join(r"app\Discord.exe"));
                if let Some(d3) = d2.parent() {
                    beta_candidates.push(d3.join(r"app\Discord.exe"));
                }
            }
        }
    }

    let beta_exe = beta_candidates.into_iter().find(|p| p.is_file());
    if let Some(exe) = beta_exe {
        let exe_str = exe.to_string_lossy().to_ascii_lowercase();
        let matched = procs
            .iter()
            .find(|pr| pr.full_path.to_ascii_lowercase() == exe_str);
        builds.push(DetectedBuild {
            id: "beta",
            found: true,
            version: "v0.1.0.2208 · Sunbird".to_string(),
            exe_path: Some(exe),
            running: matched.is_some(),
            pid: matched.map(|m| m.pid).unwrap_or(0),
        });
    } else {
        builds.push(DetectedBuild {
            id: "beta",
            found: false,
            version: String::new(),
            exe_path: None,
            running: false,
            pid: 0,
        });
    }

    builds
}

pub fn default_install_dir() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .map(|l| PathBuf::from(l).join("Leetcord"))
        .unwrap_or_else(|_| PathBuf::from(r"C:\Leetcord"))
}

fn shortcut_path() -> PathBuf {
    std::env::var("APPDATA")
        .map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\Leetcord.lnk"))
        .unwrap_or_else(|_| PathBuf::from("Leetcord.lnk"))
}

fn has_autostart_entry() -> bool {
    let sub_w = to_wide(RUN_SUBKEY);
    let val_w = to_wide(RUN_VALUE);
    let mut hkey: HKEY = ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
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
        RegCloseKey(hkey);
        rc == 0 && size >= 2
    }
}

fn set_autostart_entry(command: &str) -> Result<(), String> {
    let sub_w = to_wide(RUN_SUBKEY);
    let val_w = to_wide(RUN_VALUE);
    let cmd_w = to_wide(command);
    let mut hkey: HKEY = ptr::null_mut();
    unsafe {
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub_w.as_ptr(),
            0,
            ptr::null(),
            0,
            KEY_SET_VALUE,
            ptr::null(),
            &mut hkey,
            ptr::null_mut(),
        );
        if rc != 0 {
            return Err(format!("RegCreateKeyExW failed (code {rc})"));
        }
        let rc2 = RegSetValueExW(
            hkey,
            val_w.as_ptr(),
            0,
            REG_SZ,
            cmd_w.as_ptr() as *const u8,
            (cmd_w.len() * 2) as u32,
        );
        RegCloseKey(hkey);
        if rc2 != 0 {
            return Err(format!("RegSetValueExW failed (code {rc2})"));
        }
    }
    Ok(())
}

fn remove_autostart_entry() {
    let sub_w = to_wide(RUN_SUBKEY);
    let val_w = to_wide(RUN_VALUE);
    let mut hkey: HKEY = ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) == 0 {
            let _ = RegDeleteValueW(hkey, val_w.as_ptr());
            RegCloseKey(hkey);
        }
    }
}

pub fn scan_system_json() -> String {
    let builds = scan_discord_builds();
    let procs = list_running_processes();
    let install_dir = default_install_dir();
    let installed = install_dir.join("leetcord.exe").is_file()
        && install_dir.join("leetcord_hook.dll").is_file();

    let saved_channels = fs::read_to_string(install_dir.join("leetcord_channels.txt"))
        .unwrap_or_default()
        .trim()
        .to_string();

    let watcher_running = procs
        .iter()
        .any(|p| p.exe_name.eq_ignore_ascii_case("leetcord.exe"));

    let auto_start = if installed {
        has_autostart_entry()
    } else {
        true
    };
    let shortcut = if installed {
        shortcut_path().is_file()
    } else {
        true
    };

    let builds_json: Vec<String> = builds
        .iter()
        .map(|b| {
            format!(
                r#"{{"id":"{}","found":{},"version":"{}","running":{},"pid":{}}}"#,
                b.id,
                b.found,
                json_escape(&b.version),
                b.running,
                b.pid
            )
        })
        .collect();

    format!(
        r#"{{"type":"scan","installed":{},"installedVersion":"v{}","watcherRunning":{},"installDir":"{}","installDirDisplay":"%LocalAppData%\\Leetcord","savedChannels":"{}","autoStart":{},"shortcut":{},"builds":[{}]}}"#,
        installed,
        env!("CARGO_PKG_VERSION"),
        watcher_running,
        json_escape(&install_dir.to_string_lossy()),
        json_escape(&saved_channels),
        auto_start,
        shortcut,
        builds_json.join(",")
    )
}

/* =========================================================================
   FOLDER PICKER & COM START MENU SHORTCUT (.lnk)
   ========================================================================= */

pub fn browse_for_folder(hwnd: HWND, _current: &str) -> Option<String> {
    let title = to_wide("Choose Leetcord installation folder");
    let mut display = [0u16; 260];
    let mut bi = BROWSEINFOW {
        hwndOwner: hwnd,
        pidlRoot: ptr::null(),
        pszDisplayName: display.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: ptr::null(),
        lParam: 0,
        iImage: 0,
    };
    unsafe {
        let pidl = SHBrowseForFolderW(&mut bi);
        if pidl.is_null() {
            return None;
        }
        let mut path_buf = [0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr());
        CoTaskMemFree(pidl);
        if ok != 0 {
            let end = path_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(path_buf.len());
            let s = String::from_utf16_lossy(&path_buf[..end]);
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

unsafe fn com_vtbl_fn<T: Copy>(obj: *mut c_void, index: usize) -> T {
    let vtbl = *(obj as *const *const *const c_void);
    std::mem::transmute_copy(&*vtbl.add(index))
}

fn create_start_menu_shortcut(target_exe: &Path, work_dir: &Path, channels_csv: &str) -> Result<(), String> {
    let lnk = shortcut_path();
    if let Some(parent) = lnk.parent() {
        let _ = fs::create_dir_all(parent);
    }

    // COM STA on worker thread
    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pvReserved: *mut c_void, dwCoInit: u32) -> HRESULT;
        fn CoUninitialize();
    }

    unsafe {
        let hr_init = CoInitializeEx(ptr::null_mut(), 0x2);
        let mut psl: *mut c_void = ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_SHELL_LINK,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELL_LINK_W,
            &mut psl,
        );
        if hr != 0 || psl.is_null() {
            if hr_init == 0 || hr_init == 1 {
                CoUninitialize();
            }
            return Err(format!("CoCreateInstance(ShellLink) failed (0x{:08X})", hr as u32));
        }

        // IShellLinkW vtable:
        // [0] QI, [1] AddRef, [2] Release
        // [7] SetDescription, [9] SetWorkingDirectory, [11] SetArguments, [20] SetPath
        let set_desc: extern "system" fn(*mut c_void, *const u16) -> HRESULT = com_vtbl_fn(psl, 7);
        let set_wd: extern "system" fn(*mut c_void, *const u16) -> HRESULT = com_vtbl_fn(psl, 9);
        let set_args: extern "system" fn(*mut c_void, *const u16) -> HRESULT = com_vtbl_fn(psl, 11);
        let set_path: extern "system" fn(*mut c_void, *const u16) -> HRESULT = com_vtbl_fn(psl, 20);
        let qi: extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
            com_vtbl_fn(psl, 0);
        let release: extern "system" fn(*mut c_void) -> u32 = com_vtbl_fn(psl, 2);

        let desc_w = to_wide(&format!(
            "Leetcord — Native Discord Phoenix Launcher ({channels_csv})"
        ));
        let wd_w = to_wide(&work_dir.to_string_lossy());
        let args_w = to_wide(&format!("--channels {channels_csv}"));
        let path_w = to_wide(&target_exe.to_string_lossy());

        let _ = set_path(psl, path_w.as_ptr());
        let _ = set_wd(psl, wd_w.as_ptr());
        let _ = set_args(psl, args_w.as_ptr());
        let _ = set_desc(psl, desc_w.as_ptr());

        let mut ppf: *mut c_void = ptr::null_mut();
        let hr_pf = qi(psl, &IID_IPERSIST_FILE, &mut ppf);
        let res = if hr_pf == 0 && !ppf.is_null() {
            // IPersistFile::Save is vtable [6]
            let save: extern "system" fn(*mut c_void, *const u16, BOOL) -> HRESULT =
                com_vtbl_fn(ppf, 6);
            let pf_rel: extern "system" fn(*mut c_void) -> u32 = com_vtbl_fn(ppf, 2);
            let lnk_w = to_wide(&lnk.to_string_lossy());
            let hr_s = save(ppf, lnk_w.as_ptr(), 1);
            pf_rel(ppf);
            if hr_s == 0 {
                Ok(())
            } else {
                Err(format!("IPersistFile::Save failed (0x{:08X})", hr_s as u32))
            }
        } else {
            Err("QueryInterface(IPersistFile) failed".into())
        };

        release(psl);
        if hr_init == 0 || hr_init == 1 {
            CoUninitialize();
        }
        res
    }
}

/* =========================================================================
   BINARY SOURCE DISCOVERY, SAFE ROTATION COPY, WATCHER & ACTIONS
   ========================================================================= */

pub fn normalize_channels_csv(channels: &[String]) -> String {
    let mut list: Vec<&str> = Vec::new();
    for raw in channels {
        let t = raw.trim().to_ascii_lowercase();
        let mapped = match t.as_str() {
            "stable" | "discord" => Some("stable"),
            "canary" | "discordcanary" => Some("canary"),
            "ptb" | "discordptb" => Some("ptb"),
            "beta" | "legacy" => Some("beta"),
            "all" | "*" => return "all".to_string(),
            _ => None,
        };
        if let Some(m) = mapped {
            if !list.contains(&m) {
                list.push(m);
            }
        }
    }
    if list.is_empty() {
        "stable".to_string()
    } else {
        list.join(",")
    }
}

fn find_local_source_binaries() -> Option<(PathBuf, PathBuf)> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d1) = exe.parent() {
            dirs.push(d1.to_path_buf());
            dirs.push(d1.join("dist"));
            dirs.push(d1.join("release"));
            if let Some(d2) = d1.parent() {
                dirs.push(d2.to_path_buf());
                dirs.push(d2.join("dist"));
                dirs.push(d2.join("release"));
                dirs.push(d2.join(r"target\release"));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.clone());
        dirs.push(cwd.join("dist"));
    }
    dirs.push(std::env::temp_dir().join(r"leetcord-build\release"));

    let mut best: Option<(SystemTime, PathBuf, PathBuf)> = None;
    for dir in dirs {
        let exe = dir.join("leetcord.exe");
        let dll = dir.join("leetcord_hook.dll");
        if exe.is_file() && dll.is_file() {
            let mtime = fs::metadata(&dll)
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            let take = match &best {
                None => true,
                Some((prev, _, _)) => mtime > *prev,
            };
            if take {
                best = Some((mtime, exe, dll));
            }
        }
    }
    best.map(|(_, e, d)| (e, d))
}

fn stop_leetcord_watchers() {
    let my_pid = unsafe { GetCurrentProcessId() };
    for pr in list_running_processes() {
        if pr.exe_name.eq_ignore_ascii_case("leetcord.exe") && pr.pid != my_pid {
            unsafe {
                let hp = OpenProcess(PROCESS_TERMINATE, 0, pr.pid);
                if !hp.is_null() {
                    let _ = TerminateProcess(hp, 0);
                    CloseHandle(hp);
                }
            }
        }
    }
    std::thread::sleep(Duration::from_millis(260));
}

fn copy_binary_safely(src: &Path, dst: &Path, ts: u64) -> Result<(), String> {
    if let (Ok(s_can), Ok(d_can)) = (fs::canonicalize(src), fs::canonicalize(dst)) {
        if s_can == d_can {
            return Ok(());
        }
    }
    if dst.exists() {
        if fs::remove_file(dst).is_err() {
            // NTFS allows renaming a DLL even while loaded into a running Discord process!
            let rotated = PathBuf::from(format!("{}.old.{ts}", dst.to_string_lossy()));
            fs::rename(dst, &rotated).map_err(|e| {
                format!(
                    "Could not replace {} (file locked): {e}",
                    dst.file_name().unwrap_or_default().to_string_lossy()
                )
            })?;
        }
    }
    fs::copy(src, dst)
        .map(|_| ())
        .map_err(|e| format!("Failed to copy {}: {e}", dst.display()))
}

fn cleanup_old_rotated(dir: &Path) {
    if let Ok(rd) = fs::read_dir(dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.contains(".old.") {
                let _ = fs::remove_file(ent.path());
            }
        }
    }
}

fn emit_progress<F: Fn(String)>(emit: &F, pct: u32, step_text: &str, message: &str) {
    emit(format!(
        r#"{{"type":"progress","pct":{pct},"stepText":"{}","message":"{}"}}"#,
        json_escape(step_text),
        json_escape(message)
    ));
}

fn emit_done<F: Fn(String)>(emit: &F, title: &str, subtitle: &str, message: &str, detail: &str) {
    emit(format!(
        r#"{{"type":"done","stepText":"Complete","title":"{}","subtitle":"{}","message":"{}","detail":"{}"}}"#,
        json_escape(title),
        json_escape(subtitle),
        json_escape(message),
        json_escape(detail)
    ));
}

fn emit_error<F: Fn(String)>(emit: &F, message: &str, detail: &str) {
    emit(format!(
        r#"{{"type":"error","message":"{}","detail":"{}"}}"#,
        json_escape(message),
        json_escape(detail)
    ));
}

/* =========================================================================
   WINHTTP GITHUB RELEASES AUTO-DOWNLOAD (STANDALONE WEB-INSTALLER SUPPORT)
   ========================================================================= */

fn split_https_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("https://")?;
    let slash = rest.find('/').unwrap_or(rest.len());
    let host = rest[..slash].to_string();
    let path = if slash < rest.len() {
        rest[slash..].to_string()
    } else {
        "/".to_string()
    };
    if host.is_empty() {
        None
    } else {
        Some((host, path))
    }
}

fn winhttp_get_bytes(url: &str, accept: &str) -> Result<(u32, Vec<u8>), String> {
    let (host, path) = split_https_url(url).ok_or_else(|| format!("Invalid HTTPS URL: {url}"))?;
    let agent_w = to_wide(concat!(
        "LeetcordSetup/",
        env!("CARGO_PKG_VERSION"),
        " (+https://github.com/99f9/leetcord)"
    ));
    let host_w = to_wide(&host);
    let verb_w = to_wide("GET");
    let path_w = to_wide(&path);
    let hdr_w = to_wide(&format!("Accept: {accept}\r\n"));

    unsafe {
        let h_sess = WinHttpOpen(
            agent_w.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        );
        if h_sess.is_null() {
            return Err("WinHttpOpen failed".into());
        }

        let h_conn = WinHttpConnect(h_sess, host_w.as_ptr(), 443, 0);
        if h_conn.is_null() {
            WinHttpCloseHandle(h_sess);
            return Err(format!("WinHttpConnect failed for {host}"));
        }

        let h_req = WinHttpOpenRequest(
            h_conn,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if h_req.is_null() {
            WinHttpCloseHandle(h_conn);
            WinHttpCloseHandle(h_sess);
            return Err("WinHttpOpenRequest failed".into());
        }

        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        let _ = WinHttpSetOption(
            h_req,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = WinHttpAddRequestHeaders(
            h_req,
            hdr_w.as_ptr(),
            u32::MAX,
            WINHTTP_ADDREQ_FLAG_ADD,
        );

        let sent = WinHttpSendRequest(h_req, ptr::null(), 0, ptr::null(), 0, 0, 0);
        let recvd = if sent != 0 {
            WinHttpReceiveResponse(h_req, ptr::null_mut())
        } else {
            0
        };
        if recvd == 0 {
            WinHttpCloseHandle(h_req);
            WinHttpCloseHandle(h_conn);
            WinHttpCloseHandle(h_sess);
            return Err(format!("Network request failed for {host}"));
        }

        let mut status: u32 = 0;
        let mut status_sz: u32 = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            h_req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut status_sz,
            ptr::null_mut(),
        );

        let mut body = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(h_req, &mut avail) == 0 || avail == 0 {
                break;
            }
            let mut chunk = vec![0u8; avail as usize];
            let mut read: u32 = 0;
            if WinHttpReadData(h_req, chunk.as_mut_ptr() as *mut c_void, avail, &mut read) == 0
                || read == 0
            {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }

        WinHttpCloseHandle(h_req);
        WinHttpCloseHandle(h_conn);
        WinHttpCloseHandle(h_sess);
        Ok((status, body))
    }
}

fn extract_all_download_urls(json: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let needle = "\"browser_download_url\"";
    let mut from = 0usize;
    while let Some(rel) = json[from..].find(needle) {
        let pos = from + rel;
        if let Some(u) = json_get_str(&json[pos..], "browser_download_url") {
            if u.starts_with("https://") {
                urls.push(u);
            }
        }
        from = pos + needle.len();
    }
    urls
}

fn find_file_recursive(dir: &Path, filename: &str) -> Option<PathBuf> {
    let rd = fs::read_dir(dir).ok()?;
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_file()
            && p.file_name()
                .map(|n| n.to_string_lossy().eq_ignore_ascii_case(filename))
                .unwrap_or(false)
        {
            return Some(p);
        }
        if p.is_dir() {
            if let Some(found) = find_file_recursive(&p, filename) {
                return Some(found);
            }
        }
    }
    None
}

fn is_valid_pe(bytes: &[u8]) -> bool {
    bytes.len() > 256 && &bytes[0..2] == b"MZ"
}

fn download_direct_pair(
    exe_url: &str,
    dll_url: &str,
    stage_dir: &Path,
    tag_label: String,
) -> Result<(PathBuf, PathBuf, String), String> {
    let (s1, b1) = winhttp_get_bytes(exe_url, "application/octet-stream")?;
    if s1 != 200 || !is_valid_pe(&b1) {
        return Err(format!(
            "Failed to download leetcord.exe from GitHub Release (HTTP {s1})."
        ));
    }
    let (s2, b2) = winhttp_get_bytes(dll_url, "application/octet-stream")?;
    if s2 != 200 || !is_valid_pe(&b2) {
        return Err(format!(
            "Failed to download leetcord_hook.dll from GitHub Release (HTTP {s2})."
        ));
    }
    let exe = stage_dir.join("leetcord.exe");
    let dll = stage_dir.join("leetcord_hook.dll");
    fs::write(&exe, &b1).map_err(|e| format!("Write leetcord.exe failed: {e}"))?;
    fs::write(&dll, &b2).map_err(|e| format!("Write leetcord_hook.dll failed: {e}"))?;
    Ok((exe, dll, tag_label))
}

fn download_from_github_releases() -> Result<(PathBuf, PathBuf, String), String> {
    let stage_dir = std::env::temp_dir().join("LeetcordSetup-dl");
    let _ = fs::remove_dir_all(&stage_dir);
    fs::create_dir_all(&stage_dir).map_err(|e| format!("Failed to create temp staging: {e}"))?;

    // 1. Query GitHub Releases API to read tag_name & exact asset URLs
    match winhttp_get_bytes(GITHUB_LATEST_API, "application/vnd.github+json") {
        Ok((200, raw)) => {
            let json = String::from_utf8_lossy(&raw);
            let tag = json_get_str(&json, "tag_name").unwrap_or_else(|| "latest".to_string());
            let urls = extract_all_download_urls(&json);

            // Primary layout: direct leetcord.exe + leetcord_hook.dll assets attached to the release
            let exe_url = urls
                .iter()
                .find(|u| u.to_ascii_lowercase().ends_with("/leetcord.exe"));
            let dll_url = urls
                .iter()
                .find(|u| u.to_ascii_lowercase().ends_with("/leetcord_hook.dll"));
            if let (Some(eu), Some(du)) = (exe_url, dll_url) {
                return download_direct_pair(eu, du, &stage_dir, format!("GitHub {tag}"));
            }

            // Backwards-compatible fallback: .zip release asset
            if let Some(zip_url) = urls
                .iter()
                .find(|u| u.to_ascii_lowercase().ends_with(".zip"))
            {
                let (ds, bytes) = winhttp_get_bytes(zip_url, "application/octet-stream")?;
                if ds != 200 || bytes.is_empty() {
                    return Err(format!("Failed to download release archive (HTTP {ds})."));
                }
                let zip_path = stage_dir.join("release.zip");
                fs::write(&zip_path, &bytes).map_err(|e| format!("Write zip failed: {e}"))?;

                let extract_dir = stage_dir.join("extracted");
                fs::create_dir_all(&extract_dir).map_err(|e| e.to_string())?;

                let tar_out = std::os::windows::process::CommandExt::creation_flags(
                    Command::new("tar.exe")
                        .arg("-xf")
                        .arg(&zip_path)
                        .arg("-C")
                        .arg(&extract_dir)
                        .stdout(Stdio::null())
                        .stderr(Stdio::null()),
                    CREATE_NO_WINDOW,
                )
                .status()
                .map_err(|e| format!("tar.exe extraction failed: {e}"))?;

                if !tar_out.success() {
                    return Err("Failed to extract GitHub release archive.".into());
                }

                let exe = find_file_recursive(&extract_dir, "leetcord.exe")
                    .ok_or_else(|| "leetcord.exe missing from GitHub release archive.".to_string())?;
                let dll = find_file_recursive(&extract_dir, "leetcord_hook.dll")
                    .ok_or_else(|| "leetcord_hook.dll missing from GitHub release archive.".to_string())?;
                return Ok((exe, dll, format!("GitHub {tag}")));
            }
        }
        Ok((404, _)) => {
            return Err("No public GitHub release published yet on 99f9/leetcord.".into());
        }
        _ => {}
    }

    // 2. Rate-limit / API fallback: direct /releases/latest/download/<asset> redirect (never rate-limited)
    download_direct_pair(
        GITHUB_LATEST_EXE_URL,
        GITHUB_LATEST_DLL_URL,
        &stage_dir,
        "GitHub latest".to_string(),
    )
}

fn run_deploy_inner<F: Fn(String)>(
    is_update: bool,
    channels: &[String],
    auto_start: bool,
    shortcut: bool,
    install_dir: &Path,
    emit: F,
) {
    let channels_csv = normalize_channels_csv(channels);

    emit_progress(
        &emit,
        14,
        "1 / 5 steps",
        "Downloading latest release from GitHub (99f9/leetcord)…",
    );
    stop_leetcord_watchers();

    // Primary source: always fetch latest leetcord.exe & leetcord_hook.dll from GitHub Releases.
    // Fallback: if offline or no public release is published yet, use local sibling/dist binaries.
    let resolved: Result<(PathBuf, PathBuf, String), String> =
        match download_from_github_releases() {
            Ok(v) => Ok(v),
            Err(gh_err) => {
                if let Some((e, d)) = find_local_source_binaries() {
                    Ok((e, d, "local build (offline fallback)".to_string()))
                } else {
                    Err(gh_err)
                }
            }
        };

    let (src_exe, src_dll, source_label) = match resolved {
        Ok(v) => v,
        Err(err) => {
            emit_error(
                &emit,
                "Could not download latest Leetcord release",
                &format!(
                    "{err} Upload leetcord.exe and leetcord_hook.dll to GitHub Releases (or place them next to LeetcordSetup.exe for local testing)."
                ),
            );
            return;
        }
    };

    emit_progress(
        &emit,
        35,
        "2 / 5 steps",
        "Verifying GPUI & Media Core offsets…",
    );
    let builds = scan_discord_builds();
    let verify_target = builds
        .iter()
        .find(|b| b.found && (channels_csv == "all" || channels_csv.split(',').any(|c| c == b.id)))
        .and_then(|b| b.exe_path.clone());

    let mut verify_note = String::from("Runtime detours ready · 0 Discord files modified");
    if let Some(ref target_exe) = verify_target {
        if let Ok(out) = std::os::windows::process::CommandExt::creation_flags(
            Command::new(&src_exe)
                .arg("--verify")
                .arg(target_exe)
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
            CREATE_NO_WINDOW,
        )
        .output()
        {
            if out.status.success() {
                verify_note = "Offsets verified cleanly · 0 Discord files modified".to_string();
            }
        }
    }

    emit_progress(
        &emit,
        58,
        "3 / 5 steps",
        "Deploying leetcord.exe & leetcord_hook.dll…",
    );
    if let Err(e) = fs::create_dir_all(install_dir) {
        emit_error(
            &emit,
            "Failed to create install folder",
            &format!("{}: {e}", install_dir.display()),
        );
        return;
    }

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dest_exe = install_dir.join("leetcord.exe");
    let dest_dll = install_dir.join("leetcord_hook.dll");

    if let Err(e) = copy_binary_safely(&src_exe, &dest_exe, ts) {
        emit_error(&emit, "Could not deploy leetcord.exe", &e);
        return;
    }
    if let Err(e) = copy_binary_safely(&src_dll, &dest_dll, ts) {
        emit_error(&emit, "Could not deploy leetcord_hook.dll", &e);
        return;
    }
    cleanup_old_rotated(install_dir);

    let _ = fs::write(install_dir.join("leetcord_channels.txt"), &channels_csv);

    emit_progress(
        &emit,
        80,
        "4 / 5 steps",
        "Registering Windows auto-start & Start Menu…",
    );
    let watch_cmd = format!(
        "\"{}\" --watch --channels {}",
        dest_exe.to_string_lossy(),
        channels_csv
    );
    if auto_start {
        if let Err(e) = set_autostart_entry(&watch_cmd) {
            emit_error(&emit, "Failed to register Windows auto-start", &e);
            return;
        }
    } else {
        remove_autostart_entry();
    }

    if shortcut {
        let _ = create_start_menu_shortcut(&dest_exe, install_dir, &channels_csv);
    }

    emit_progress(
        &emit,
        94,
        "5 / 5 steps",
        "Starting silent --watch background service…",
    );
    let spawn_res = std::os::windows::process::CommandExt::creation_flags(
        Command::new(&dest_exe)
            .arg("--watch")
            .arg("--channels")
            .arg(&channels_csv)
            .current_dir(install_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
        CREATE_NO_WINDOW,
    )
    .spawn();

    if let Err(e) = spawn_res {
        emit_error(&emit, "Failed to launch background watcher", &e.to_string());
        return;
    }

    std::thread::sleep(Duration::from_millis(260));

    let title = if is_update {
        "Leetcord updated"
    } else {
        "You’re all set"
    };
    emit_done(
        &emit,
        title,
        "Watcher is running silently. Open Discord Settings → Leetcord.",
        &format!("Ready — Targets: {channels_csv}"),
        &format!(
            "Source: {source_label} · Installed in {} · {verify_note}",
            install_dir.display()
        ),
    );
}

pub fn run_install<F: Fn(String)>(
    channels: &[String],
    auto_start: bool,
    shortcut: bool,
    install_dir: &Path,
    emit: F,
) {
    run_deploy_inner(false, channels, auto_start, shortcut, install_dir, emit);
}

pub fn run_update<F: Fn(String)>(
    channels: &[String],
    auto_start: bool,
    shortcut: bool,
    install_dir: &Path,
    emit: F,
) {
    run_deploy_inner(true, channels, auto_start, shortcut, install_dir, emit);
}

pub fn run_uninstall<F: Fn(String)>(install_dir: &Path, emit: F) {
    emit_progress(&emit, 25, "1 / 3 steps", "Stopping Leetcord background watcher…");
    stop_leetcord_watchers();

    emit_progress(&emit, 60, "2 / 3 steps", "Removing Windows startup key & shortcut…");
    remove_autostart_entry();
    let _ = fs::remove_file(shortcut_path());

    emit_progress(&emit, 88, "3 / 3 steps", "Cleaning Leetcord binaries…");
    let mut locked_note = String::new();
    if install_dir.exists() {
        for fname in ["leetcord.exe", "leetcord_hook.dll", "leetcord_channels.txt"] {
            let p = install_dir.join(fname);
            if p.exists() && fs::remove_file(&p).is_err() {
                locked_note = format!(
                    "{fname} is currently loaded in a running Discord Phoenix process — close Discord to remove the remaining file."
                );
            }
        }
        cleanup_old_rotated(install_dir);
    }

    let detail = if locked_note.is_empty() {
        "Config & Message Logger store preserved. Discord Phoenix remains completely stock."
            .to_string()
    } else {
        locked_note
    };

    emit_done(
        &emit,
        "Leetcord removed",
        "Background watcher stopped and startup entries removed.",
        "Uninstalled cleanly.",
        &detail,
    );
}

pub fn launch_first_selected_discord(channels: &[String]) -> Result<(), String> {
    let builds = scan_discord_builds();
    let target = builds
        .iter()
        .find(|b| b.found && channels.iter().any(|c| c.eq_ignore_ascii_case(b.id)))
        .or_else(|| builds.iter().find(|b| b.found))
        .and_then(|b| b.exe_path.clone())
        .ok_or_else(|| "No Discord Phoenix executable found".to_string())?;

    Command::new(&target)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_channels() {
        let v = vec!["Canary".into(), "stable".into(), "stable".into()];
        assert_eq!(normalize_channels_csv(&v), "canary,stable");
        assert_eq!(normalize_channels_csv(&["all".into()]), "all");
        assert_eq!(normalize_channels_csv(&[]), "stable");
    }

    #[test]
    fn test_json_helpers() {
        let raw = r#"{"cmd":"install","height":644,"autoStart":true,"shortcut":false,"channels":["stable","canary"],"installDir":"C:\\Users\\Test\\Leetcord"}"#;
        assert_eq!(json_get_str(raw, "cmd").as_deref(), Some("install"));
        assert_eq!(json_get_i32(raw, "height"), Some(644));
        assert_eq!(json_get_bool(raw, "autoStart"), Some(true));
        assert_eq!(json_get_bool(raw, "shortcut"), Some(false));
        assert_eq!(
            json_get_str_array(raw, "channels"),
            vec!["stable".to_string(), "canary".to_string()]
        );
        assert_eq!(
            json_get_str(raw, "installDir").as_deref(),
            Some(r"C:\Users\Test\Leetcord")
        );
    }

    #[test]
    fn test_parse_phoenix_ver() {
        assert!(parse_phoenix_ver("phoenix-2.0.101784") > parse_phoenix_ver("phoenix-2.0.101321"));
    }

    #[test]
    fn test_github_url_helpers() {
        assert_eq!(
            split_https_url("https://api.github.com/repos/99f9/leetcord/releases/latest"),
            Some((
                "api.github.com".to_string(),
                "/repos/99f9/leetcord/releases/latest".to_string()
            ))
        );
        let sample = r#"{"tag_name":"v1.0.0","assets":[{"browser_download_url":"https://github.com/99f9/leetcord/releases/download/v1.0.0/Leetcord-v1.0.0-win64.zip"}]}"#;
        assert_eq!(
            extract_all_download_urls(sample),
            vec!["https://github.com/99f9/leetcord/releases/download/v1.0.0/Leetcord-v1.0.0-win64.zip"]
        );
    }
}
