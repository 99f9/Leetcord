//! Leetcord — Native Discord Phoenix Client Launcher & Plugin Hub Loader
//!
//! Double-clicking `leetcord.exe`:
//!   1. Finds Discord Phoenix (`%LOCALAPPDATA%\DiscordPhoenix\app\Discord.exe` or portable `.\app\Discord.exe`)
//!   2. Launches Discord Phoenix if not already running (no console window)
//!   3. Automatically injects `leetcord_hook.dll` (native GPUI [Leetcord -> Plugin Hub] + Auto-Offset Finder)
//!
//! Optional CLI flags:
//!   leetcord.exe --console                   Show live log console while launching & injecting
//!   leetcord.exe --discord <path>            Explicit path to Discord Phoenix Discord.exe
//!   leetcord.exe --verify [Discord.exe]      Run Auto-Offset Finder offline & verify all 17 offsets
//!   leetcord.exe --find-offsets [Discord.exe] Discover offsets & write leetcord_offsets.json

#![windows_subsystem = "windows"]

use std::collections::HashSet;
use std::env;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use leetcord_hook::config as hook_config;
use leetcord_hook::detour;
use leetcord_hook::native_menu;
use leetcord_hook::offsets::{self, PeView};
use leetcord_hook::plugins::{
    fake_mute_deafen, follow_user, msglog, no_telemetry, platform_spoofer, proxy, silent_call,
    silent_typing, stereo,
};
use leetcord_hook::updater::{self, UpdateCheckResult};

const WATCHER_MUTEX_NAME: &str = "Local\\LeetcordWatcher_99f9";

fn main() {
    let args: Vec<String> = env::args().collect();
    let want_console = args.iter().any(|a| a == "--console");
    let want_watch = args.iter().any(|a| a == "--watch" || a == "--autostart");
    let cli_channels = args
        .windows(2)
        .find(|w| w[0] == "--channels")
        .map(|w| w[1].clone());
    let want_stable_only = args.iter().any(|a| a == "--stable-only");
    let want_all_flag = args.iter().any(|a| a == "--all-channels");
    let want_verify = args.iter().any(|a| a == "--verify" || a == "--find-offsets");
    let want_check_update = args.iter().any(|a| a == "--check-update");
    let want_version = args.iter().any(|a| a == "--version" || a == "-V");
    let want_help = args.iter().any(|a| a == "--help" || a == "-h");

    if want_help || want_version || want_verify || want_check_update {
        attach_or_alloc_console(false);
    } else if want_console {
        attach_or_alloc_console(true);
    }

    if want_help {
        println!(
            "Leetcord v{} — Native Discord Phoenix Modding Client & Plugin Hub (by 99f9)",
            updater::APP_VERSION
        );
        println!("Source: {}", updater::GITHUB_REPO_URL);
        println!();
        println!("Usage:");
        println!("  leetcord.exe                              Launch Discord Phoenix with Leetcord (silent)");
        println!("  leetcord.exe --watch                      Run silently in background and attach to selected Discord Phoenix build(s)");
        println!("  leetcord.exe --channels <list>            Target specific Phoenix build(s): stable, canary, ptb, beta, or all");
        println!("  leetcord.exe --stable-only                Restrict auto-attach strictly to Discord Stable Phoenix");
        println!("  leetcord.exe --all-channels               Attach to all Discord Phoenix builds (Stable/Canary/PTB/Beta)");
        println!("  leetcord.exe --console                    Launch with live log console");
        println!("  leetcord.exe --discord <Discord.exe>      Specify custom Discord Phoenix binary path");
        println!("  leetcord.exe --verify [Discord.exe]       Run Auto-Offset Finder offline & verify all hooks");
        println!("  leetcord.exe --find-offsets [Discord.exe] Run Auto-Offset Finder & save leetcord_offsets.json");
        println!("  leetcord.exe --check-update               Check github.com/99f9/leetcord for a newer release");
        println!("  leetcord.exe -V, --version                Print Leetcord version and exit");
        return;
    }

    if want_version {
        println!("leetcord v{}", updater::APP_VERSION);
        return;
    }

    if want_check_update {
        println!(
            "Checking {} for updates (installed: v{})...",
            updater::GITHUB_REPO_URL,
            updater::APP_VERSION
        );
        match updater::check_for_update() {
            UpdateCheckResult::UpdateAvailable(info) => {
                println!(
                    "UPDATE AVAILABLE [{}]: {} -> {}",
                    info.importance.label(),
                    info.current_version,
                    info.latest_version
                );
                if let Some(ref msg) = info.message {
                    println!("What's new  : {msg}");
                }
                println!("Release page: {}", info.release_url);
            }
            UpdateCheckResult::UpToDate => {
                println!("Up to date (v{}).", updater::APP_VERSION);
            }
            UpdateCheckResult::NoReleaseYet => {
                println!("No published release found yet on GitHub.");
            }
            UpdateCheckResult::Error(e) => {
                eprintln!("Update check failed: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    if want_verify {
        let write_json = args.iter().any(|a| a == "--find-offsets");
        let target = args
            .iter()
            .skip(1)
            .find(|a| !a.starts_with('-'))
            .map(PathBuf::from)
            .or_else(|| locate_discord_phoenix_exe(&ChannelFilter::all()))
            .unwrap_or_else(|| {
                eprintln!("ERROR: could not auto-locate Discord Phoenix; pass a path after --verify");
                std::process::exit(1);
            });
        run_verify(&target, write_json);
        return;
    }

    let custom_discord = args
        .windows(2)
        .find(|w| w[0] == "--discord")
        .map(|w| PathBuf::from(&w[1]));

    let exe_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));

    // Seamless background auto-update swap (if `pending_update\` was staged by the hook)
    apply_pending_update_if_present(&exe_dir);

    let channel_filter = if let Some(ref csv) = cli_channels {
        ChannelFilter::parse(csv)
    } else if want_stable_only {
        ChannelFilter::stable_only()
    } else if want_all_flag {
        ChannelFilter::all()
    } else {
        load_saved_channel_filter(&exe_dir).unwrap_or_else(ChannelFilter::all)
    };

    let dll_primary = exe_dir.join("leetcord_hook.dll");
    let dll_v2 = exe_dir.join("leetcord_hook_v2.dll");
    let dll_path = if dll_primary.exists() {
        dll_primary
    } else {
        dll_v2
    };
    let log_path = exe_dir.join("leetcord.log");

    if !dll_path.exists() {
        let msg = format!(
            "leetcord_hook.dll was not found next to leetcord.exe:\n{}",
            dll_path.display()
        );
        report_error(&msg, want_console);
        std::process::exit(1);
    }

    // Single-instance guard in background --watch mode
    let mut watcher_mutex = if want_watch {
        match acquire_single_instance_mutex(WATCHER_MUTEX_NAME) {
            Some(h) => Some(h),
            None => {
                if want_console {
                    println!("Leetcord background watcher is already running.");
                }
                return;
            }
        }
    } else {
        None
    };

    if want_console {
        println!("============================================================");
        println!(
            " Leetcord v{} — Native Discord Phoenix Launcher (by 99f9)",
            updater::APP_VERSION
        );
        println!("============================================================");
        println!("  Hook DLL : {}", dll_path.display());
        println!("  Log file : {}", log_path.display());
        println!("  Targets  : {}", channel_filter.to_csv());
        println!("  UI       : Native GPUI [Leetcord -> Plugin Hub] in Settings");
        println!("  Offsets  : Local cache -> GitHub DB -> Live Auto-Offset Finder");
        println!("------------------------------------------------------------");
    }

    let mut log_pos = fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
    let mut injected: HashSet<u32> = HashSet::new();

    // 1. In normal launch mode (not --watch), launch the targeted Discord Phoenix if it isn't running yet.
    if !want_watch {
        let existing = find_phoenix_processes(&channel_filter, custom_discord.as_deref());
        if existing.is_empty() {
            let Some(discord_exe) = custom_discord.clone().or_else(|| locate_discord_phoenix_exe(&channel_filter)) else {
                report_error(
                    &format!(
                        "Could not locate Discord Phoenix for target channel(s): {}.\n\n\
                         Checked %LOCALAPPDATA%\\Discord*\\phoenix-*, DiscordPhoenix\\app\\Discord.exe, and .\\app\\Discord.exe.\n\
                         Pass --discord <path\\to\\Discord.exe> or --channels <stable|canary|ptb|beta|all>.",
                        channel_filter.to_csv()
                    ),
                    want_console,
                );
                std::process::exit(1);
            };

            if want_console {
                println!("[*] Launching Discord Phoenix: {}", discord_exe.display());
            }
            let spawned_pid = match spawn_discord_phoenix(&discord_exe) {
                Ok(pid) => pid,
                Err(e) => {
                    report_error(&format!("Failed to launch Discord Phoenix:\n{e}"), want_console);
                    std::process::exit(1);
                }
            };
            // Inject as early as possible (<80ms) so startup hooks (e.g. Platform Spoofer)
            // intercept `SuperProperties::serialize` before Gateway `IDENTIFY`.
            thread::sleep(Duration::from_millis(50));
            for _ in 0..40 {
                if inject_dll(spawned_pid, &dll_path).is_ok() {
                    injected.insert(spawned_pid);
                    if want_console {
                        println!(
                            "[+] Attached Leetcord to Discord Phoenix (pid={spawned_pid}, {}).",
                            discord_exe.display()
                        );
                        println!("[*] Open User Settings -> [Leetcord] -> [Plugins]!");
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        } else if want_console {
            println!("[*] Discord Phoenix is already running — attaching Leetcord...");
        }
    } else if want_console {
        println!("[*] Running in background watcher mode (--watch)...");
    }

    // 2. Wait for Discord Phoenix process(es) & inject leetcord_hook.dll
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let procs = find_phoenix_processes(&channel_filter, custom_discord.as_deref());
        let live_pids: HashSet<u32> = procs.iter().map(|(p, _)| *p).collect();
        injected.retain(|pid| live_pids.contains(pid));

        for (pid, path) in procs {
            if injected.contains(&pid) {
                continue;
            }
            if is_module_loaded(pid, "leetcord_hook.dll")
                || is_module_loaded(pid, "leetcord_hook_v2.dll")
            {
                injected.insert(pid);
                if want_console {
                    println!("[*] Leetcord is already loaded in Discord Phoenix (pid={pid}).");
                }
                continue;
            }
            if is_module_loaded(pid, "phoenix_settings_hook.dll") {
                injected.insert(pid);
                let msg = format!(
                    "Discord Phoenix (pid={pid}) already has the older phoenix_settings_hook.dll loaded.\n\
                     Please restart Discord Phoenix once, then run leetcord.exe again."
                );
                report_error(&msg, want_console);
                continue;
            }
            match inject_dll(pid, &dll_path) {
                Ok(()) => {
                    injected.insert(pid);
                    if want_console {
                        println!("[+] Attached Leetcord to Discord Phoenix (pid={pid}, {path}).");
                        println!("[*] Open User Settings -> [Leetcord] -> [Plugin Hub]!");
                    }
                }
                Err(e) => {
                    if want_console {
                        eprintln!("[!] Injection into pid={pid} failed: {e}");
                    }
                }
            }
        }

        if want_console {
            stream_log(&log_path, &mut log_pos);
            thread::sleep(Duration::from_millis(300));
            continue;
        }

        if want_watch {
            let restart_flag = exe_dir.join("restart_watcher.flag");
            if restart_flag.exists() || updater::staged_update_version(&exe_dir).is_some() {
                if updater::staged_update_version(&exe_dir).is_some() {
                    let _ = updater::apply_staged_update(&exe_dir, false);
                }
                let _ = fs::remove_file(&restart_flag);
                if let Some(h) = watcher_mutex.take() {
                    unsafe { CloseHandle(h) };
                }
                use std::os::windows::process::CommandExt;
                let mut cmd = std::process::Command::new(exe_dir.join("leetcord.exe"));
                cmd.arg("--watch").current_dir(&exe_dir);
                if let Some(ref csv) = cli_channels {
                    cmd.args(["--channels", csv.as_str()]);
                } else if want_stable_only {
                    cmd.arg("--stable-only");
                } else if want_all_flag {
                    cmd.arg("--all-channels");
                }
                if want_console {
                    cmd.arg("--console");
                } else {
                    cmd.creation_flags(0x0800_0000);
                }
                let _ = cmd.spawn();
                return;
            }
            let poll_ms = if !injected.is_empty() { 1000 } else { 150 };
            thread::sleep(Duration::from_millis(poll_ms));
            continue;
        }

        // Silent GUI launch mode: once injected, exit cleanly!
        if !injected.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            report_error(
                "Timed out waiting for Discord Phoenix (Discord.exe) to start.",
                false,
            );
            std::process::exit(1);
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn apply_pending_update_if_present(exe_dir: &Path) {
    updater::cleanup_old_backups(exe_dir);
    if updater::staged_update_version(exe_dir).is_some() {
        let _ = updater::apply_staged_update(exe_dir, false);
    }
}

fn acquire_single_instance_mutex(name: &str) -> Option<isize> {
    let w = to_wide(name);
    unsafe {
        let h = CreateMutexW(ptr::null(), 0, w.as_ptr());
        if h == 0 {
            return None;
        }
        if GetLastError() == 183 {
            // ERROR_ALREADY_EXISTS
            CloseHandle(h);
            return None;
        }
        Some(h)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ChannelFilter {
    stable: bool,
    canary: bool,
    ptb: bool,
    beta: bool,
}

impl ChannelFilter {
    const fn all() -> Self {
        Self {
            stable: true,
            canary: true,
            ptb: true,
            beta: true,
        }
    }

    const fn stable_only() -> Self {
        Self {
            stable: true,
            canary: false,
            ptb: false,
            beta: false,
        }
    }

    fn parse(raw: &str) -> Self {
        let mut f = Self {
            stable: false,
            canary: false,
            ptb: false,
            beta: false,
        };
        for tok in raw.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
            match tok.trim().to_ascii_lowercase().as_str() {
                "" => {}
                "all" | "*" => return Self::all(),
                "stable" | "discord" => f.stable = true,
                "canary" | "discordcanary" => f.canary = true,
                "ptb" | "discordptb" => f.ptb = true,
                "beta" | "legacy" | "discordphoenix" => f.beta = true,
                _ => {}
            }
        }
        if !f.stable && !f.canary && !f.ptb && !f.beta {
            Self::all()
        } else {
            f
        }
    }

    fn to_csv(self) -> String {
        if self.stable && self.canary && self.ptb && self.beta {
            return "all".to_string();
        }
        let mut parts = Vec::new();
        if self.stable {
            parts.push("stable");
        }
        if self.canary {
            parts.push("canary");
        }
        if self.ptb {
            parts.push("ptb");
        }
        if self.beta {
            parts.push("beta");
        }
        if parts.is_empty() {
            "all".to_string()
        } else {
            parts.join(",")
        }
    }

    fn matches_exe_name(self, exe_name: &str) -> bool {
        if exe_name.eq_ignore_ascii_case("DiscordCanary.exe") {
            self.canary
        } else if exe_name.eq_ignore_ascii_case("DiscordPTB.exe") {
            self.ptb
        } else if exe_name.eq_ignore_ascii_case("Discord.exe") {
            self.stable || self.beta
        } else {
            false
        }
    }

    fn matches_path(self, path: &Path) -> bool {
        let lower = path.to_string_lossy().to_ascii_lowercase();
        // Explicitly ignore standard Electron Discord installs (`\app-1.0.xxxx\`)
        if lower.contains(r"\discord\app-")
            || lower.contains(r"\discordptb\app-")
            || lower.contains(r"\discordcanary\app-")
        {
            return false;
        }
        if lower.contains(r"\discordcanary\phoenix-") {
            return self.canary;
        }
        if lower.contains(r"\discordptb\phoenix-") {
            return self.ptb;
        }
        if lower.contains(r"\discord\phoenix-") {
            return self.stable;
        }
        if lower.contains("discordphoenix") {
            return self.beta;
        }
        if lower.contains(r"\phoenix-") {
            if lower.ends_with("discordcanary.exe") {
                return self.canary;
            }
            if lower.ends_with("discordptb.exe") {
                return self.ptb;
            }
            return self.stable;
        }
        // Fallback for portable/renamed folders: Discord Phoenix Beta is a ~500MB binary (>350MB)
        if self.beta {
            return fs::metadata(path)
                .map(|m| m.len() > 350 * 1024 * 1024)
                .unwrap_or(false);
        }
        false
    }
}

fn load_saved_channel_filter(exe_dir: &Path) -> Option<ChannelFilter> {
    let raw = fs::read_to_string(exe_dir.join("leetcord_channels.txt")).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(ChannelFilter::parse(trimmed))
    }
}

/// Scans `%LOCALAPPDATA%\<channel>\phoenix-*\<exe_name>` and returns the highest-versioned match.
fn find_latest_official_phoenix(local_app: &Path, channel_dir: &str, exe_name: &str) -> Option<PathBuf> {
    let root = local_app.join(channel_dir);
    let entries = fs::read_dir(&root).ok()?;
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if name.to_ascii_lowercase().starts_with("phoenix-") {
            let exe = ent.path().join(exe_name);
            if exe.exists() {
                found.push((name, exe));
            }
        }
    }
    // Sort descending so newest `phoenix-2.0.xxxxxx` comes first
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, p)| p).next()
}

fn locate_discord_phoenix_exe(filter: &ChannelFilter) -> Option<PathBuf> {
    if let Ok(local_app) = env::var("LOCALAPPDATA") {
        let la = PathBuf::from(&local_app);
        // 1. Official Discord Phoenix 2.0 installs matching the configured channel filter
        if filter.stable {
            if let Some(p) = find_latest_official_phoenix(&la, "Discord", "Discord.exe") {
                return Some(p);
            }
        }
        if filter.canary {
            if let Some(p) = find_latest_official_phoenix(&la, "DiscordCanary", "DiscordCanary.exe") {
                return Some(p);
            }
        }
        if filter.ptb {
            if let Some(p) = find_latest_official_phoenix(&la, "DiscordPTB", "DiscordPTB.exe") {
                return Some(p);
            }
        }
        // 2. Legacy Discord Phoenix Beta installs
        if filter.beta {
            for p in [
                la.join("DiscordPhoenix").join("app").join("Discord.exe"),
                la.join("DiscordPhoenix").join("Discord.exe"),
            ] {
                if p.exists() && filter.matches_path(&p) {
                    return Some(p);
                }
            }
        }
    }
    // 3. Portable / local copies next to leetcord.exe
    if filter.beta {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(exe) = env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("app").join("Discord.exe"));
                candidates.push(dir.join("Discord.exe"));
                if let Some(parent) = dir.parent() {
                    candidates.push(parent.join("app").join("Discord.exe"));
                }
            }
        }
        return candidates
            .into_iter()
            .find(|p| p.exists() && filter.matches_path(p));
    }
    None
}

fn sync_startup_proxy_env_from_config() {
    let Some(cfg_path) = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("leetcord_config.ini")))
    else {
        return;
    };
    if let Ok(txt) = fs::read_to_string(&cfg_path) {
        let cfg = hook_config::LeetcordConfig::from_ini(&txt);
        proxy::sync_process_env(&cfg);
    }
}

fn spawn_discord_phoenix(exe: &Path) -> Result<u32, String> {
    // Propagate HTTP_PROXY / HTTPS_PROXY / ALL_PROXY / NO_PROXY into the Discord child
    // environment when the Proxy plugin is enabled so early pre-injection requests use it too.
    sync_startup_proxy_env_from_config();

    let mut cmd = to_wide(&format!("\"{}\"", exe.display()));
    let work_dir = exe
        .parent()
        .map(|d| to_wide(&d.display().to_string()));
    unsafe {
        let mut si: StartupInfoW = std::mem::zeroed();
        si.cb = std::mem::size_of::<StartupInfoW>() as u32;
        let mut pi: ProcessInformation = std::mem::zeroed();
        let ok = CreateProcessW(
            ptr::null(),
            cmd.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            0,
            ptr::null(),
            work_dir.as_ref().map(|w| w.as_ptr()).unwrap_or(ptr::null()),
            &si,
            &mut pi,
        );
        if ok == 0 {
            return Err(format!("CreateProcessW failed (err={})", GetLastError()));
        }
        let pid = pi.dw_process_id;
        CloseHandle(pi.h_thread);
        CloseHandle(pi.h_process);
        Ok(pid)
    }
}

fn stream_log(log_path: &Path, log_pos: &mut u64) {
    if let Ok(mut f) = File::open(log_path) {
        if let Ok(meta) = f.metadata() {
            if meta.len() < *log_pos {
                *log_pos = 0;
            }
            if meta.len() > *log_pos && f.seek(SeekFrom::Start(*log_pos)).is_ok() {
                let mut buf = String::new();
                if f.read_to_string(&mut buf).is_ok() {
                    *log_pos = meta.len();
                    for line in buf.lines() {
                        println!("  [leetcord] {line}");
                    }
                }
            }
        }
    }
}

fn run_verify(path: &Path, write_json: bool) {
    println!("============================================================");
    println!(" Leetcord Auto-Offset Finder Verification");
    println!("============================================================");
    println!("  Binary  : {}", path.display());

    let version = offsets::read_file_version(path);
    println!("  Version : {version}");

    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("ERROR reading {}: {e}", path.display());
            std::process::exit(1);
        }
    };
    let Some(pe) = PeView::from_disk_bytes(&bytes) else {
        eprintln!("ERROR: invalid PE64 image");
        std::process::exit(1);
    };

    println!(
        "  PE      : ImageBase=0x{:x} .text=0x{:x}B .rdata=0x{:x}B .pdata=0x{:x}B",
        pe.image_base,
        pe.text.len(),
        pe.rdata.len(),
        pe.pdata.len()
    );

    match offsets::auto_find_offsets(&pe, &version) {
        Ok(o) => {
            println!("------------------------------------------------------------");
            println!(
                "[OK] Auto-Offset Finder succeeded in {} ms ({}/{} offsets)!",
                o.scan_ms,
                o.resolved_count(),
                offsets::SettingsOffsets::TOTAL_COUNT
            );
            println!("  [Settings]");
            println!(
                "    category_table_rva         = 0x{:x} (staff_idx={}, sec_id=0x{:02x})",
                o.category_table_rva, o.staff_category_index, o.injected_section_id
            );
            println!("    sidebar_main_rva           = 0x{:x}", o.sidebar_main_rva);
            println!("    section_visible_pred_rva   = 0x{:x}", o.section_visible_pred_rva);
            println!("    category_header_render_rva = 0x{:x}", o.category_header_render_rva);
            println!("    section_title_rva          = 0x{:x}", o.section_title_rva);
            println!("    shared_string_from_rva     = 0x{:x}", o.shared_string_from_rva);
            println!(
                "    section_main_rva           = 0x{:x} (section_id_offset=0x{:x})",
                o.section_main_rva, o.section_id_offset
            );
            println!("    try_redirect_section_rva   = 0x{:x}", o.try_redirect_section_rva);
            println!("    sync_section_panel_rva     = 0x{:x}", o.sync_section_panel_rva);
            println!("    empty_any_element_rva      = 0x{:x}", o.empty_any_element_rva);
            println!("    user_settings_drop_rva     = 0x{:x}", o.user_settings_drop_rva);
            println!("  [Native GPUI / Mana]");
            println!("    gpui_div_rva               = 0x{:x}", o.gpui_div_rva);
            println!("    div_into_any_rva           = 0x{:x}", o.div_into_any_rva);
            println!("    shared_string_into_any_rva = 0x{:x}", o.shared_string_into_any_rva);
            println!("    div_push_any_rva           = 0x{:x}", o.div_push_any_rva);
            println!(
                "    div_style_rva              = 0x{:x} (style_shift=+0x{:x})",
                o.div_style_rva, o.style_shift
            );
            println!("    mana_text_new_rva          = 0x{:x}", o.mana_text_new_rva);
            println!("    div_child_mana_text_rva    = 0x{:x}", o.div_child_mana_text_rva);
            println!(
                "    mana_button_new_rva        = 0x{:x} (variant=+0x{:x}, size=+0x{:x}, on_click=+0x{:x})",
                o.mana_button_new_rva,
                o.mana_button_variant_off,
                o.mana_button_size_off,
                o.mana_button_on_click_off
            );
            println!("    div_child_mana_button_rva  = 0x{:x}", o.div_child_mana_button_rva);
            println!("    rgba_to_hsla_rva           = 0x{:x}", o.rgba_to_hsla_rva);
            println!("    app_notify_rva             = 0x{:x}", o.app_notify_rva);
            println!("    panic_location_rva         = 0x{:x}", o.panic_location_rva);

            let hooks: [(&str, u32); 7] = [
                ("section_visible_pred", o.section_visible_pred_rva),
                ("category_header_render", o.category_header_render_rva),
                ("SettingsSection::title", o.section_title_rva),
                ("host::section::main", o.section_main_rva),
                ("try_redirect_section", o.try_redirect_section_rva),
                ("sync_section_panel", o.sync_section_panel_rva),
                ("UserSettings::drop_slow", o.user_settings_drop_rva),
            ];
            println!("------------------------------------------------------------");
            let mut all_ok = true;
            for (name, rva) in hooks {
                if rva == 0 {
                    println!("  [WARN] {name:<24} -> skipped (optional)");
                    continue;
                }
                if let Some(code) = pe.text_slice(rva, 32) {
                    let mut stolen = 0usize;
                    let mut ok = true;
                    while stolen < 14 {
                        match unsafe { detour::insn_len(code.as_ptr().add(stolen)) } {
                            Some(n) if stolen + n <= code.len() => stolen += n,
                            _ => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if ok {
                        println!("  [OK]   {name:<24} @ 0x{rva:x} (prologue stolen={stolen}B)");
                    } else {
                        println!("  [FAIL] {name:<24} @ 0x{rva:x} (unsupported prologue opcode)");
                        all_ok = false;
                    }
                } else {
                    println!("  [FAIL] {name:<24} @ 0x{rva:x} (out of .text)");
                    all_ok = false;
                }
            }

            if write_json {
                let out_path = Path::new("leetcord_offsets.json");
                if fs::write(out_path, o.to_json()).is_ok() {
                    println!("Saved offsets to {}", out_path.display());
                }
            }

            // Also verify all 9 Phoenix Stereo hooks (in sibling discord_media_core.dll for Phoenix 2.0,
            // or inside Discord.exe for legacy Beta), Message Logger, Silent Typing, and No Telemetry!
            println!("------------------------------------------------------------");
            let media_dll_path = path.parent().map(|d| d.join("discord_media_core.dll"));
            let media_bytes = media_dll_path
                .as_ref()
                .filter(|p| p.exists())
                .and_then(|p| fs::read(p).ok());
            let media_pe_opt = media_bytes.as_deref().and_then(PeView::from_disk_bytes);
            let (stereo_target_name, stereo_pe) = match media_pe_opt.as_ref() {
                Some(mpe) => ("discord_media_core.dll", mpe),
                None => ("Discord.exe", &pe),
            };
            let stereo_res = stereo::resolve_hooks(stereo_pe);
            let stereo_sigs = stereo::verify_signatures(stereo_pe);
            println!(
                "  [Built-in Plugin: Phoenix Stereo ({} hooks in {stereo_target_name}, capture_fmt=+0x{:x}/+0x{:x}, tap_ch=+0x{:x})]",
                stereo_sigs.len(),
                stereo_res.capture_sr_off,
                stereo_res.capture_ch_off,
                stereo_res.tap_ch_off
            );
            for (name, rva_opt) in stereo_sigs {
                match rva_opt {
                    Some(rva) => {
                        if let Some(code) = stereo_pe.text_slice(rva, 32) {
                            let mut stolen = 0usize;
                            let mut ok = true;
                            while stolen < 14 {
                                match unsafe { detour::insn_len(code.as_ptr().add(stolen)) } {
                                    Some(n) if stolen + n <= code.len() => stolen += n,
                                    _ => {
                                        ok = false;
                                        break;
                                    }
                                }
                            }
                            if ok {
                                println!("  [OK]   {name:<32} @ 0x{rva:x} (prologue stolen={stolen}B)");
                            } else {
                                println!("  [FAIL] {name:<32} @ 0x{rva:x} (unsupported prologue)");
                                all_ok = false;
                            }
                        }
                    }
                    None => {
                        println!("  [FAIL] {name:<32} -> signature not uniquely matched");
                        all_ok = false;
                    }
                }
            }

            println!("------------------------------------------------------------");
            let ml = msglog::verify_signatures(&pe);
            let ui = ml.chat_ui;
            println!(
                "  [Built-in Plugin: Message Logger v2.0 (100% Client-Only, 6 hooks, color_abi=Hsla (fg), ui_ready={})]",
                ui.core_ready()
            );
            let ml_list: [(&str, Option<u32>); 6] = [
                ("READY (self user ID)", ml.ready_rva),
                ("MESSAGE_CREATE", ml.msg_create_rva),
                ("MESSAGE_UPDATE (observer)", ml.msg_update_rva),
                ("MESSAGE_DELETE", ml.msg_delete_rva),
                ("render_message_row (GPUI)", ui.render_msg_row_rva),
                ("resolve_run_color (fg red)", ml.resolve_run_color_rva),
            ];
            println!(
                "    Chat UI helpers: new_div={:#x} style_mut={:#x}(pad=+{:#x}) flex={:#x} col={:#x} wrap={:#x} w_full={:#x} text_color={:#x} bg={:#x} font={:#x} lh={:#x} gap={:#x} push_child={:#x} push_text={:#x}",
                ui.new_boxed_div_rva.unwrap_or(0),
                ui.style_mut_rva.unwrap_or(0),
                ui.pad_top_off,
                ui.flex_rva.unwrap_or(0),
                ui.flex_col_rva.unwrap_or(0),
                ui.flex_wrap_rva.unwrap_or(0),
                ui.w_full_rva.unwrap_or(0),
                ui.text_color_rva.unwrap_or(0),
                ui.bg_rva.unwrap_or(0),
                ui.font_size_rva.unwrap_or(0),
                ui.line_height_rva.unwrap_or(0),
                ui.gap_rva.unwrap_or(0),
                ui.push_child_rva.unwrap_or(0),
                ui.push_text_rva.unwrap_or(0),
            );
            if !ui.core_ready() {
                all_ok = false;
            }
            for (name, rva_opt) in ml_list {
                match rva_opt {
                    Some(rva) => {
                        if let Some(code) = pe.text_slice(rva, 32) {
                            let mut stolen = 0usize;
                            let mut ok = true;
                            while stolen < 14 {
                                match unsafe { detour::insn_len(code.as_ptr().add(stolen)) } {
                                    Some(n) if stolen + n <= code.len() => stolen += n,
                                    _ => {
                                        ok = false;
                                        break;
                                    }
                                }
                            }
                            if ok {
                                println!("  [OK]   {name:<32} @ 0x{rva:x} (prologue stolen={stolen}B)");
                            } else {
                                println!("  [FAIL] {name:<32} @ 0x{rva:x} (unsupported prologue)");
                                all_ok = false;
                            }
                        }
                    }
                    None => {
                        println!("  [FAIL] {name:<32} -> could not resolve");
                        all_ok = false;
                    }
                }
            }

            println!("------------------------------------------------------------");
            let ty = silent_typing::verify_signatures(&pe);
            println!(
                "  [Built-in Plugin: Silent Typing (2 hooks, chan_arg={})]",
                ty.chan_arg_idx
            );
            let ty_list: [(&str, Option<u32>); 2] = [
                ("Client::send_typing", ty.send_typing_rva),
                ("TYPING_START (Gateway)", ty.typing_start_rva),
            ];
            for (name, rva_opt) in ty_list {
                match rva_opt {
                    Some(rva) => {
                        if let Some(code) = pe.text_slice(rva, 32) {
                            let mut stolen = 0usize;
                            let mut ok = true;
                            while stolen < 14 {
                                match unsafe { detour::insn_len(code.as_ptr().add(stolen)) } {
                                    Some(n) if stolen + n <= code.len() => stolen += n,
                                    _ => {
                                        ok = false;
                                        break;
                                    }
                                }
                            }
                            if ok {
                                println!("  [OK]   {name:<32} @ 0x{rva:x} (prologue stolen={stolen}B)");
                            } else {
                                println!("  [FAIL] {name:<32} @ 0x{rva:x} (unsupported prologue)");
                                all_ok = false;
                            }
                        }
                    }
                    None => {
                        println!("  [FAIL] {name:<32} -> could not resolve");
                        all_ok = false;
                    }
                }
            }

            println!("------------------------------------------------------------");
            let nt = no_telemetry::verify_signatures(&pe);
            let nt_total = 3 + usize::from(nt.science_direct_rva.is_some());
            println!(
                "  [Built-in Plugin: No Telemetry ({nt_total} hooks, batch_st=+0x{:x}, direct_st=+0x{:x})]",
                nt.science_batch_state_off, nt.science_direct_state_off
            );
            let nt_list: [(&str, Option<u32>, bool); 4] = [
                ("science_batch_poll (/science)", nt.science_batch_rva, true),
                ("science_direct_poll (/science)", nt.science_direct_rva, false),
                ("flush_metrics_v2 (/metrics/v2)", nt.flush_metrics_rva, true),
                ("sentry_envelope (Sentry)", nt.sentry_envelope_rva, true),
            ];
            for (name, rva_opt, required) in nt_list {
                match rva_opt {
                    Some(rva) => {
                        if let Some(code) = pe.text_slice(rva, 32) {
                            let mut stolen = 0usize;
                            let mut ok = true;
                            while stolen < 14 {
                                match unsafe { detour::insn_len(code.as_ptr().add(stolen)) } {
                                    Some(n) if stolen + n <= code.len() => stolen += n,
                                    _ => {
                                        ok = false;
                                        break;
                                    }
                                }
                            }
                            if ok {
                                println!("  [OK]   {name:<32} @ 0x{rva:x} (prologue stolen={stolen}B)");
                            } else {
                                println!("  [FAIL] {name:<32} @ 0x{rva:x} (unsupported prologue)");
                                all_ok = false;
                            }
                        }
                    }
                    None if !required => {
                        println!("  [INFO] {name:<32} -> not present in this build");
                    }
                    None => {
                        println!("  [FAIL] {name:<32} -> could not resolve");
                        all_ok = false;
                    }
                }
            }

            let mut verify_hook_list = |items: &[(&str, Option<u32>, bool, bool)]| {
                for &(name, rva_opt, required, check_prologue) in items {
                    match rva_opt {
                        Some(rva) if check_prologue => {
                            if let Some(code) = pe.text_slice(rva, 32) {
                                let mut stolen = 0usize;
                                let mut ok = true;
                                while stolen < 14 {
                                    match unsafe { detour::insn_len(code.as_ptr().add(stolen)) } {
                                        Some(n) if stolen + n <= code.len() => stolen += n,
                                        _ => {
                                            ok = false;
                                            break;
                                        }
                                    }
                                }
                                if ok {
                                    println!("  [OK]   {name:<32} @ 0x{rva:x} (prologue stolen={stolen}B)");
                                } else {
                                    println!("  [FAIL] {name:<32} @ 0x{rva:x} (unsupported prologue)");
                                    all_ok = false;
                                }
                            }
                        }
                        Some(rva) => {
                            println!("  [OK]   {name:<32} @ 0x{rva:x} (direct call)");
                        }
                        None if !required => {
                            println!("  [INFO] {name:<32} -> not present in this build");
                        }
                        None => {
                            println!("  [FAIL] {name:<32} -> could not resolve");
                            all_ok = false;
                        }
                    }
                }
            };

            println!("------------------------------------------------------------");
            let ps = platform_spoofer::verify_signatures(&pe);
            let ps_live = ps.build_identify_rva.is_some() || ps.handle_frame_rva.is_some();
            println!(
                "  [Built-in Plugin: Platform Spoofer (live Gateway cmd=7, os=+0x{:x}, browser=+0x{:x}, sid=+0x{:x}, op=+0x{:x}, json=+0x{:x}, enc=+0x{:x})]",
                ps.os_off, ps.browser_off, ps.session_id_off, ps.out_op_off, ps.out_json_off, ps.session_encoding_off
            );
            verify_hook_list(&[
                ("SuperProperties::serialize", ps.super_props_ser_rva, true, true),
                ("Gateway::build_identify_frame", ps.build_identify_rva, ps_live, true),
                ("Gateway::build_resume_or_id", ps.build_resume_or_identify_rva, ps_live, true),
                ("Gateway::handle_frame", ps.handle_frame_rva, ps_live, true),
                ("Client::reconnect_gateway", ps.client_reconnect_gw_rva, ps_live, false),
            ]);

            println!("------------------------------------------------------------");
            let fv = fake_mute_deafen::verify_signatures(&pe);
            let fv_2_0 = fv.send_vsu_rva.is_some();
            let fv_mc = media_pe_opt
                .as_ref()
                .map(fake_mute_deafen::verify_media_core_signatures);
            println!(
                "  [Built-in Plugin: Fake Mute & Deafen (UI-synced media_core + VSU, op=0x{:x}, st=+0x{:x}/+0x{:x}, ch=+0x{:x}, m=+0x{:x}, d=+0x{:x}, v=+0x{:x})]",
                fv.voice_mute_cmd_op, fv.client_state_off_a, fv.client_state_off_b, fv.chan_off, fv.mute_off, fv.deaf_off, fv.video_off
            );
            verify_hook_list(&[
                ("Client::emit_voice_cmd", fv.emit_voice_cmd_rva, fv_2_0, false),
                ("VoiceStateUpdate::serialize", fv.vsu_serialize_rva, true, true),
                ("Client::send_voice_state_update", fv.send_vsu_rva, false, false),
            ]);
            let mut fv_mc_ok = true;
            if let (Some(mpe), Some(mc)) = (media_pe_opt.as_ref(), fv_mc) {
                match mc.engine_sync_rva {
                    Some(rva) => {
                        if let Some(code) = mpe.text_slice(rva, 32) {
                            let mut stolen = 0usize;
                            let mut ok = true;
                            while stolen < 14 {
                                match unsafe { detour::insn_len(code.as_ptr().add(stolen)) } {
                                    Some(n) if stolen + n <= code.len() => stolen += n,
                                    _ => {
                                        ok = false;
                                        break;
                                    }
                                }
                            }
                            if ok {
                                println!(
                                    "  [OK]   {:<32} @ 0x{rva:x} in discord_media_core.dll (m=+0x{:x}, d=+0x{:x}, stolen={stolen}B)",
                                    "Engine::sync_self_mute_deafen", mc.self_mute_off, mc.self_deaf_off
                                );
                            } else {
                                println!("  [FAIL] Engine::sync_self_mute_deafen    @ 0x{rva:x} (unsupported prologue)");
                                fv_mc_ok = false;
                            }
                        }
                    }
                    None => {
                        println!("  [FAIL] Engine::sync_self_mute_deafen    -> not found in discord_media_core.dll");
                        fv_mc_ok = false;
                    }
                }
            }

            println!("------------------------------------------------------------");
            let sc = silent_call::verify_signatures(&pe);
            println!("  [Built-in Plugin: Silent Call (1 hook)]");
            verify_hook_list(&[("Client::ring_call", sc.ring_call_rva, true, true)]);

            println!("------------------------------------------------------------");
            let fu = follow_user::verify_signatures(&pe);
            println!("  [Built-in Plugin: Follow User (2 hooks + 2 voice helpers)]");
            verify_hook_list(&[
                ("VOICE_STATE_UPDATE (Gateway)", fu.voice_state_rva, true, true),
                ("VOICE_STATE_UPDATE_BATCH", fu.voice_state_batch_rva, true, true),
                ("Client::join_voice_channel", fu.join_voice_rva, false, false),
                ("Client::disconnect_voice", fu.disconnect_voice_rva, false, false),
            ]);

            println!("------------------------------------------------------------");
            let px = proxy::resolve_hooks(&pe);
            println!("  [Built-in Plugin: Proxy (1 hook + 4 helpers)]");
            verify_hook_list(&[
                ("ProxyResolver::resolve", px.resolve_rva, true, true),
                ("ProxyResolver::direct", px.direct_rva, true, false),
                ("Route::parse (server.rs)", px.route_parse_rva, true, false),
                ("libdiscord_net::global_resolver", px.global_resolver_rva, false, false),
                ("ProxyResolver::on_settings_chg", px.on_settings_changed_rva, false, false),
            ]);

            println!("------------------------------------------------------------");
            let nm = native_menu::verify_signatures(&pe);
            let is_2_0 = fv_2_0;
            println!(
                "  [Native Discord Menus (stride=0x{:x}, props=+0x{:x}/0x{:x}, disc={})]",
                nm.item_stride, nm.props_off, nm.props_size, nm.checkbox_discriminant
            );
            verify_hook_list(&[
                ("UserContextMenu::voice_items", nm.user_voice_items_rva, is_2_0, true),
                ("AudioDeviceMenu::build_items", nm.audio_device_items_rva, is_2_0, true),
                ("MenuCheckboxProps::new", nm.checkbox_props_new_rva, is_2_0, false),
                (
                    "Vec<MenuItem>::push/grow_one",
                    nm.vec_menu_push_rva.or(nm.vec_menu_grow_one_rva),
                    is_2_0,
                    false,
                ),
                ("GlobalClient::get (live VC)", nm.global_client_get_rva, false, false),
            ]);

            if !fv_mc_ok {
                all_ok = false;
            }
            if !all_ok {
                std::process::exit(2);
            }
        }
        Err(e) => {
            eprintln!("[FAIL] Auto-Offset Finder error: {e}");
            std::process::exit(1);
        }
    }
}

fn attach_or_alloc_console(always_alloc: bool) {
    unsafe {
        if AttachConsole(0xFFFF_FFFF) == 0 && always_alloc {
            AllocConsole();
        }
    }
}

fn report_error(msg: &str, to_console: bool) {
    if to_console {
        eprintln!("ERROR: {msg}");
    } else {
        let title = to_wide("Leetcord");
        let body = to_wide(msg);
        unsafe {
            MessageBoxW(0, body.as_ptr(), title.as_ptr(), 0x10); // MB_ICONERROR
        }
    }
}

// ============================================================================
// Process & Module Enumeration + DLL Injection (Win32)
// ============================================================================

fn normalize_win_path(p: &Path) -> String {
    let abs = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = abs.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_ascii_lowercase()
}

fn find_phoenix_processes(filter: &ChannelFilter, custom_target: Option<&Path>) -> Vec<(u32, String)> {
    let target_norm = custom_target.map(normalize_win_path);
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(0x2, 0);
        if snap == -1 {
            return out;
        }
        let mut pe: ProcessEntry32W = std::mem::zeroed();
        pe.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let nul = pe
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(pe.sz_exe_file.len());
                let name = String::from_utf16_lossy(&pe.sz_exe_file[..nul]);
                if let Some(ref want_path) = target_norm {
                    let want_exe = custom_target
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                        .unwrap_or("");
                    if !want_exe.is_empty() && name.eq_ignore_ascii_case(want_exe) {
                        if let Some(full) = query_process_image_path(pe.th32_process_id) {
                            if normalize_win_path(Path::new(&full)) == *want_path {
                                out.push((pe.th32_process_id, full));
                            }
                        }
                    }
                } else if filter.matches_exe_name(&name) {
                    if let Some(full) = query_process_image_path(pe.th32_process_id) {
                        if filter.matches_path(Path::new(&full)) {
                            out.push((pe.th32_process_id, full));
                        }
                    }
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

fn is_module_loaded(pid: u32, mod_name: &str) -> bool {
    unsafe {
        let snap = CreateToolhelp32Snapshot(0x18, pid); // TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32
        if snap == -1 {
            return false;
        }
        let mut me: ModuleEntry32W = std::mem::zeroed();
        me.dw_size = std::mem::size_of::<ModuleEntry32W>() as u32;
        let mut found = false;
        if Module32FirstW(snap, &mut me) != 0 {
            loop {
                let nul = me
                    .sz_module
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(me.sz_module.len());
                let name = String::from_utf16_lossy(&me.sz_module[..nul]);
                if name.eq_ignore_ascii_case(mod_name) {
                    found = true;
                    break;
                }
                if Module32NextW(snap, &mut me) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}

unsafe fn query_process_image_path(pid: u32) -> Option<String> {
    let h = OpenProcess(0x1000, 0, pid);
    if h == 0 {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
    CloseHandle(h);
    if ok != 0 && len > 0 {
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    } else {
        None
    }
}

fn inject_dll(pid: u32, dll_path: &Path) -> Result<(), String> {
    let abs = fs::canonicalize(dll_path).unwrap_or_else(|_| dll_path.to_path_buf());
    let path_str = abs.to_string_lossy();
    let clean = path_str.strip_prefix(r"\\?\").unwrap_or(&path_str);
    let mut wide: Vec<u16> = clean.encode_utf16().collect();
    wide.push(0);
    let byte_len = wide.len() * 2;

    unsafe {
        let h_proc = OpenProcess(0x043A, 0, pid);
        if h_proc == 0 {
            return Err("OpenProcess failed (try matching privileges)".into());
        }
        let remote_mem = VirtualAllocEx(h_proc, ptr::null_mut(), byte_len, 0x3000, 0x04);
        if remote_mem.is_null() {
            CloseHandle(h_proc);
            return Err("VirtualAllocEx failed".into());
        }
        let mut written = 0usize;
        if WriteProcessMemory(
            h_proc,
            remote_mem,
            wide.as_ptr() as *const c_void,
            byte_len,
            &mut written,
        ) == 0
        {
            VirtualFreeEx(h_proc, remote_mem, 0, 0x8000);
            CloseHandle(h_proc);
            return Err("WriteProcessMemory failed".into());
        }

        let k32 = to_wide("kernel32.dll");
        let h_k32 = GetModuleHandleW(k32.as_ptr());
        let load_lib = GetProcAddress(h_k32, b"LoadLibraryW\0".as_ptr());
        if load_lib.is_null() {
            VirtualFreeEx(h_proc, remote_mem, 0, 0x8000);
            CloseHandle(h_proc);
            return Err("GetProcAddress(LoadLibraryW) failed".into());
        }

        let h_thread = CreateRemoteThread(
            h_proc,
            ptr::null(),
            0,
            load_lib,
            remote_mem,
            0,
            ptr::null_mut(),
        );
        if h_thread == 0 {
            VirtualFreeEx(h_proc, remote_mem, 0, 0x8000);
            CloseHandle(h_proc);
            return Err("CreateRemoteThread failed".into());
        }

        WaitForSingleObject(h_thread, 8000);
        CloseHandle(h_thread);
        VirtualFreeEx(h_proc, remote_mem, 0, 0x8000);
        CloseHandle(h_proc);
        Ok(())
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

#[repr(C)]
struct StartupInfoW {
    cb: u32,
    lp_reserved: *mut u16,
    lp_desktop: *mut u16,
    lp_title: *mut u16,
    dw_x: u32,
    dw_y: u32,
    dw_x_size: u32,
    dw_y_size: u32,
    dw_x_count_chars: u32,
    dw_y_count_chars: u32,
    dw_fill_attribute: u32,
    dw_flags: u32,
    w_show_window: u16,
    cb_reserved2: u16,
    lp_reserved2: *mut u8,
    h_std_input: isize,
    h_std_output: isize,
    h_std_error: isize,
}

#[repr(C)]
struct ProcessInformation {
    h_process: isize,
    h_thread: isize,
    dw_process_id: u32,
    dw_thread_id: u32,
}

#[repr(C)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

#[repr(C)]
struct ModuleEntry32W {
    dw_size: u32,
    th32_module_id: u32,
    th32_process_id: u32,
    glbl_cnt_usage: u32,
    proc_cnt_usage: u32,
    mod_base_addr: *mut u8,
    mod_base_size: u32,
    h_module: isize,
    sz_module: [u16; 256],
    sz_exe_path: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn AttachConsole(pid: u32) -> i32;
    fn AllocConsole() -> i32;
    fn GetLastError() -> u32;
    fn CreateMutexW(attr: *const c_void, initial_owner: i32, name: *const u16) -> isize;
    fn CreateProcessW(
        app: *const u16,
        cmd: *mut u16,
        proc_attr: *const c_void,
        thread_attr: *const c_void,
        inherit: i32,
        flags: u32,
        env: *const c_void,
        dir: *const u16,
        si: *const StartupInfoW,
        pi: *mut ProcessInformation,
    ) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
    fn Process32FirstW(snap: isize, entry: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snap: isize, entry: *mut ProcessEntry32W) -> i32;
    fn Module32FirstW(snap: isize, entry: *mut ModuleEntry32W) -> i32;
    fn Module32NextW(snap: isize, entry: *mut ModuleEntry32W) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn QueryFullProcessImageNameW(
        h_proc: isize,
        flags: u32,
        name: *mut u16,
        size: *mut u32,
    ) -> i32;
    fn VirtualAllocEx(
        h_proc: isize,
        addr: *mut c_void,
        size: usize,
        alloc_type: u32,
        prot: u32,
    ) -> *mut c_void;
    fn VirtualFreeEx(h_proc: isize, addr: *mut c_void, size: usize, free_type: u32) -> i32;
    fn WriteProcessMemory(
        h_proc: isize,
        base: *mut c_void,
        buf: *const c_void,
        size: usize,
        written: *mut usize,
    ) -> i32;
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn GetProcAddress(h_mod: isize, name: *const u8) -> *const c_void;
    fn CreateRemoteThread(
        h_proc: isize,
        attr: *const c_void,
        stack: usize,
        start: *const c_void,
        param: *mut c_void,
        flags: u32,
        tid: *mut u32,
    ) -> isize;
    fn WaitForSingleObject(h: isize, ms: u32) -> u32;
    fn CloseHandle(h: isize) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, flags: u32) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_filter_parses_and_isolates_builds() {
        let canary = ChannelFilter::parse("canary");
        assert_eq!(canary.to_csv(), "canary");
        assert!(canary.matches_path(Path::new(
            r"C:\Users\1337\AppData\Local\DiscordCanary\phoenix-2.0.101828\DiscordCanary.exe"
        )));
        assert!(!canary.matches_path(Path::new(
            r"C:\Users\1337\AppData\Local\Discord\phoenix-2.0.101321\Discord.exe"
        )));
        assert!(!canary.matches_path(Path::new(
            r"C:\Users\1337\AppData\Local\DiscordCanary\app-1.0.1432\DiscordCanary.exe"
        )));

        let multi = ChannelFilter::parse("stable, canary");
        assert_eq!(multi.to_csv(), "stable,canary");
        assert!(multi.matches_path(Path::new(
            r"C:\Users\1337\AppData\Local\Discord\phoenix-2.0.101321\Discord.exe"
        )));
        assert!(multi.matches_path(Path::new(
            r"C:\Users\1337\AppData\Local\DiscordCanary\phoenix-2.0.101828\DiscordCanary.exe"
        )));
        assert!(!multi.matches_path(Path::new(
            r"C:\Users\1337\AppData\Local\DiscordPTB\phoenix-2.0.101828\DiscordPTB.exe"
        )));

        let all = ChannelFilter::parse("all");
        assert_eq!(all.to_csv(), "all");
        assert!(all.matches_path(Path::new(
            r"C:\Users\1337\AppData\Local\DiscordPhoenix\app\Discord.exe"
        )));
        assert!(!all.matches_path(Path::new(
            r"C:\Users\1337\AppData\Local\Discord\app-1.0.9271\Discord.exe"
        )));
    }
}
