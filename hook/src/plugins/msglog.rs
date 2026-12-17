//! Leetcord Built-in Plugin: Message Logger v2.0 (100% Client-Only Native GPUI + Illegalcord Parity)
//!
//! ZERO mutation of `libdiscord`'s message store: `message.content` is NEVER modified in
//! `MESSAGE_CREATE`, `MESSAGE_UPDATE`, or `MESSAGE_DELETE`. Editing your own message, copying
//! text, replying, or forwarding ALWAYS sees the 100% raw unmodified Discord message —
//! nothing logged by Leetcord can ever leak or be visible to other users.
//!
//! Hooks (7/7 auto-resolved across Official Stable 2.0, Canary 2.0, and Legacy Beta):
//!   1. `READY`                    -> captures logged-in user ID for `ignoreSelf` / `ignoreSelfEdits`
//!   2. `MESSAGE_CREATE`           -> caches message + attachments + flags + `normalizeNonce` anti-bypass
//!   3. `MESSAGE_UPDATE`           -> records edit history + timestamps + deleted attachments (passthrough!)
//!   4. `MESSAGE_DELETE` / `_BULK` -> blocks non-ignored deletes (forwards ignored ones), triggers
//!                                    content-free repaint without mutating `message.content`
//!   5. `render_message_row`       -> 100% client-only GPUI wrapper: renders edit history & per-word
//!                                    #F47068/#85E89D diffs above the real message, applies Red Text /
//!                                    Red Overlay / Collapse Deleted styling & `[deleted]` badges
//!   6. `render_markdown_inline`   -> preserved as lightweight hook / fallback
//!   7. `resolve_run_color`        -> paints deleted message text runs in native `#F04747` Danger Red
//!                                    when `RENDER_MSG_DELETED` is active (zero zero-width markers!)

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::{self, DeleteStyle, LeetcordConfig};
use crate::detour;
use crate::gpui::{self, SharedString};
use crate::offsets::PeView;
use crate::plugins::msglog_diff::{
    DiffKind, DiffPart, build_view_segments, create_message_diff,
};
use crate::plugins::scan_aob;

// ============================================================================
// Constants & Signatures
// ============================================================================

/// Exact Illegalcord / Vencord palette (`0xRRGGBBAA`):
const DELETED_COLOR_RGBA: u32 = 0xF047_47FF; // `--status-danger` (#f04747)
const DELETED_OVERLAY_BG_RGBA: u32 = 0xF047_4726; // `hsl(red / 15%)` overlay tint
const EDITED_OLD_COLOR_RGBA: u32 = 0x8A91_9BFF; // Muted gray (#8a919b)
const TIMESTAMP_COLOR_RGBA: u32 = 0x6D72_7BFF; // Subtle timestamp gray
const DIFF_REMOVED_RGBA: u32 = 0xF470_68FF; // `.messagelogger-diff-removed` (#f47068)
const DIFF_ADDED_RGBA: u32 = 0x85E8_9DFF; // `.messagelogger-diff-added` (#85e89d)

/// Verified offset of `message_id: u64` inside `render_message_row`'s `arg1` (`&Message`)
/// across Beta 0.1, Official Stable 2.0, and Official Canary 2.0.
const MSG_ID_OFFSET: usize = 0x1F8;

/// Discord message flags bit for Ephemeral messages (`1 << 6 = 64`).
const MSG_FLAG_EPHEMERAL: u64 = 64;

const MAX_CACHED_MESSAGES: usize = 8192;
const MAX_PERSISTED_MESSAGES: usize = 2000;
const MAX_EDIT_VERSIONS: usize = 16;

macro_rules! aob {
    ($($tok:tt),* $(,)?) => { &[$(aob!(@b $tok)),*] };
    (@b ?) => { None };
    (@b $x:literal) => { Some($x) };
}

/// Fallback AOBs for `MESSAGE_CREATE` & `MESSAGE_DELETE` if `.rdata` dispatch table scan fails.
const PAT_MSG_CREATE: &[Option<u8>] = aob![
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53,
    0xB8, 0x38, 0x15, 0x00, 0x00, 0xE8, ?, ?, ?, ?,
    0x48, 0x29, 0xC4, 0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00, 0x00, 0x00,
    0x66, 0x44, 0x0F, 0x7F, 0x85, 0xA0, 0x14, 0x00, 0x00,
    0x66, 0x0F, 0x7F, 0xBD, 0x90, 0x14, 0x00, 0x00,
    0x66, 0x0F, 0x7F, 0xB5, 0x80, 0x14, 0x00, 0x00,
    0x48, 0xC7, 0x85, 0x78, 0x14, 0x00, 0x00, 0xFE, 0xFF, 0xFF, 0xFF,
    0x4D, 0x89, 0xCE, 0x4D, 0x89, 0xC5, 0x48, 0x89, 0xD3, 0x49, 0x89
];

const PAT_MSG_DELETE: &[Option<u8>] = aob![
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53,
    0x48, 0x81, 0xEC, 0x48, 0x02, 0x00, 0x00,
    0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00, 0x00, 0x00,
    0x66, 0x44, 0x0F, 0x7F, 0x85, 0xB0, 0x01, 0x00, 0x00,
    0x66, 0x0F, 0x7F, 0xBD, 0xA0, 0x01, 0x00, 0x00,
    0x66, 0x0F, 0x7F, 0xB5, 0x90, 0x01, 0x00, 0x00,
    0x48, 0xC7, 0x85, 0x88, 0x01, 0x00, 0x00, 0xFE, 0xFF, 0xFF, 0xFF,
    0x4C, 0x89, 0xCB, 0x4C, 0x89, 0xC6, 0x49, 0x89, 0xD7, 0x48, 0x89, 0xCF, 0x48, 0x8D, 0x4D, 0x50, 0x4C
];

/// Prologue signature of 0-arg `new_boxed_div() -> *mut BoxedDiv` (unique across Beta 0.1, Stable 2.0, Canary 2.0).
const PAT_NEW_BOXED_DIV: &[Option<u8>] = aob![
    0x55, 0x56, 0x48, 0x81, 0xEC, 0x38, 0x01, 0x00, 0x00,
    0x48, 0x8D, 0xAC, 0x24, 0x80, 0x00, 0x00, 0x00,
    0x48, 0xC7, 0x85, 0xB0, 0x00, 0x00, 0x00, 0xFE, 0xFF, 0xFF, 0xFF,
    0xE8, ?, ?, ?, ?,
    0x48, 0x85, 0xC0, 0x74, 0x0A,
    0x48, 0x81, 0xC4, 0x38, 0x01, 0x00, 0x00, 0x5E, 0x5D, 0xC3,
    0x48, 0xC7, 0x45, 0xB0, 0x02, 0x00, 0x00, 0x00
];

// ============================================================================
// ABI Types & Global State
// ============================================================================

#[repr(C)]
struct DispatchEvent {
    name_ptr: *const u8,
    name_len: usize,
    json_ptr: *const u8,
    json_len: usize,
}

type FnDispatchHandler = unsafe extern "C" fn(
    out: *mut u8,
    state: *mut u8,
    event: *const DispatchEvent,
    change_set: *mut u8,
) -> *mut u8;

type FnRenderMessageRow = unsafe extern "C" fn(
    msg: *const u8,
    a2: *const u8,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
    a7: usize,
    a8: usize,
) -> *mut u8;

type FnResolveRunColor = unsafe extern "C" fn(
    out: *mut u8,
    theme: *const u8,
    text_style: *const u8,
    run: *const u8,
    a5: usize,
) -> *mut u8;

static ORIG_READY: AtomicUsize = AtomicUsize::new(0);
static ORIG_MSG_CREATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_MSG_UPDATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_MSG_DELETE: AtomicUsize = AtomicUsize::new(0);
static ORIG_RENDER_MSG_ROW: AtomicUsize = AtomicUsize::new(0);
static ORIG_RESOLVE_RUN_COLOR: AtomicUsize = AtomicUsize::new(0);

// Resolved native client-only chat UI (`BoxedDiv`) function pointers (absolute VAs)
static FN_NEW_BOXED_DIV: AtomicUsize = AtomicUsize::new(0);
static FN_BOXED_STYLE_MUT: AtomicUsize = AtomicUsize::new(0);
static BOXED_PAD_TOP_OFF: AtomicU32 = AtomicU32::new(0);
static FN_BOXED_FLEX: AtomicUsize = AtomicUsize::new(0);
static FN_BOXED_FLEX_COL: AtomicUsize = AtomicUsize::new(0);
static FN_BOXED_FLEX_WRAP: AtomicUsize = AtomicUsize::new(0);
static FN_BOXED_W_FULL: AtomicUsize = AtomicUsize::new(0);
static FN_BOXED_TEXT_COLOR: AtomicUsize = AtomicUsize::new(0);
static FN_BOXED_BG: AtomicUsize = AtomicUsize::new(0);
static FN_BOXED_FONT_SIZE: AtomicUsize = AtomicUsize::new(0);
static FN_BOXED_LINE_HEIGHT: AtomicUsize = AtomicUsize::new(0);
static FN_BOXED_GAP: AtomicUsize = AtomicUsize::new(0);
static FN_BOXED_ROUNDED: AtomicUsize = AtomicUsize::new(0);
static FN_BOXED_PUSH_CHILD: AtomicUsize = AtomicUsize::new(0);
static FN_BOXED_PUSH_TEXT: AtomicUsize = AtomicUsize::new(0);

static HOOKS_ACTIVE: AtomicU32 = AtomicU32::new(0);
static RED_HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
static CLIENT_UI_ACTIVE: AtomicBool = AtomicBool::new(false);
static DELETED_COUNT: AtomicU64 = AtomicU64::new(0);
static EDITED_COUNT: AtomicU64 = AtomicU64::new(0);
static DELETED_ATT_COUNT: AtomicU64 = AtomicU64::new(0);
static PERSISTED_COUNT: AtomicU64 = AtomicU64::new(0);
static NONCE_BLOCKED_COUNT: AtomicU64 = AtomicU64::new(0);
static RED_RENDER_LOGGED: AtomicBool = AtomicBool::new(false);
static CLIENT_UI_LOGGED: AtomicBool = AtomicBool::new(false);
static PENDING_RESTORE: AtomicBool = AtomicBool::new(false);

static STORE_PATH: OnceLock<PathBuf> = OnceLock::new();
static MSG_CACHE: OnceLock<Mutex<MessageCache>> = OnceLock::new();
static SELF_USER_ID: OnceLock<Mutex<String>> = OnceLock::new();

thread_local! {
    static IN_SYNTHETIC_EVENT: Cell<bool> = const { Cell::new(false) };
    /// Non-zero `0xRRGGBBAA` set during `render_message_row` for deleted messages in Red Text mode.
    /// Read ONLY by the foreground `resolve_run_color` detour (never affects background highlight!).
    static RENDER_COLOR_OVERRIDE: Cell<u32> = const { Cell::new(0) };
}

#[derive(Clone, Copy, Debug)]
pub struct MsgLogStats {
    pub hooks_active: u32,
    pub hooks_total: u32,
    pub red_hook_active: bool,
    pub deleted_count: u64,
    pub edited_count: u64,
    pub deleted_att_count: u64,
    pub persisted_count: u64,
    pub nonce_blocked_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryFilter {
    All,
    Deleted,
    Edited,
    Attachments,
}

impl HistoryFilter {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Deleted,
            2 => Self::Edited,
            3 => Self::Attachments,
            _ => Self::All,
        }
    }
}

#[derive(Clone, Debug)]
pub struct LoggedEditSummary {
    pub content: String,
    pub timestamp_unix: u64,
    pub time_label: String,
}

#[derive(Clone, Debug)]
pub struct LoggedAttachment {
    pub id: String,
    pub filename: String,
    pub url: String,
    pub deleted: bool,
}

#[derive(Clone, Debug)]
pub struct LoggedMsgSummary {
    pub channel_id: String,
    pub msg_id: String,
    pub guild_id: String,
    pub author: String,
    pub author_id: String,
    pub is_bot: bool,
    pub latest_raw: String,
    pub display_content: String,
    pub edit_history: Vec<LoggedEditSummary>,
    pub deleted_attachments: Vec<String>,
    pub deleted: bool,
    pub deleted_at_unix: u64,
    pub last_event_unix: u64,
    pub event_time_label: String,
}

#[derive(Clone, Debug, Default)]
pub struct HistoryPage {
    pub items: Vec<LoggedMsgSummary>,
    pub page: usize,
    pub total_pages: usize,
    pub filtered_total: usize,
    pub all_count: usize,
    pub deleted_count: usize,
    pub edited_count: usize,
    pub att_count: usize,
}

pub fn stats_snapshot() -> MsgLogStats {
    MsgLogStats {
        hooks_active: HOOKS_ACTIVE.load(Ordering::Relaxed),
        hooks_total: 6,
        red_hook_active: RED_HOOK_ACTIVE.load(Ordering::Relaxed)
            && CLIENT_UI_ACTIVE.load(Ordering::Relaxed),
        deleted_count: DELETED_COUNT.load(Ordering::Relaxed),
        edited_count: EDITED_COUNT.load(Ordering::Relaxed),
        deleted_att_count: DELETED_ATT_COUNT.load(Ordering::Relaxed),
        persisted_count: PERSISTED_COUNT.load(Ordering::Relaxed),
        nonce_blocked_count: NONCE_BLOCKED_COUNT.load(Ordering::Relaxed),
    }
}

pub fn current_self_id() -> String {
    let live = SELF_USER_ID
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    if !live.is_empty() {
        return live;
    }
    config::get().msglog_cached_self_id
}

pub fn self_user_id_u64() -> u64 {
    current_self_id().trim().parse::<u64>().unwrap_or(0)
}

fn set_self_user_id(uid: String) {
    if uid.is_empty() {
        return;
    }
    let lock = SELF_USER_ID.get_or_init(|| Mutex::new(String::new()));
    let changed = if let Ok(mut g) = lock.lock() {
        if *g != uid {
            *g = uid.clone();
            true
        } else {
            false
        }
    } else {
        false
    };
    if changed {
        let cur = config::get();
        if cur.msglog_cached_self_id != uid {
            let _ = config::update(|c| c.msglog_cached_self_id = uid.clone());
        }
        crate::log_line(&format!("[msglog] Captured self user_id={uid} from READY"));
    }
}

/// Request replaying saved deleted messages (using their 100% raw original JSON) on the next Gateway event.
pub fn request_restore_replay() {
    PENDING_RESTORE.store(true, Ordering::Release);
}

/// Queries persisted/notable logged messages (excluding empty scrollback stubs),
/// filters FIRST across all entries, sorts by actual event timestamp descending (newest first),
/// and returns the requested page + live per-category counts.
pub fn query_logged_messages(
    filter: HistoryFilter,
    hide_bots: bool,
    search: &str,
    page: usize,
    page_size: usize,
) -> HistoryPage {
    let Ok(c) = cache().lock() else {
        return HistoryPage::default();
    };
    query_cache_messages(&c, filter, hide_bots, search, page, page_size)
}

fn query_cache_messages(
    c: &MessageCache,
    filter: HistoryFilter,
    hide_bots: bool,
    search: &str,
    page: usize,
    page_size: usize,
) -> HistoryPage {
    let q = search.trim().to_ascii_lowercase();
    let mut base_entries: Vec<&CachedMsg> = c
        .map
        .values()
        .filter(|e| e.is_persistable() && (!hide_bots || !e.is_bot))
        .collect();

    // Sort newest edit/delete event first (tie-break by msg_id descending)
    base_entries.sort_by(|a, b| {
        b.last_event_unix()
            .cmp(&a.last_event_unix())
            .then_with(|| b.msg_id.len().cmp(&a.msg_id.len()))
            .then_with(|| b.msg_id.cmp(&a.msg_id))
    });

    let mut all_count = 0usize;
    let mut deleted_count = 0usize;
    let mut edited_count = 0usize;
    let mut att_count = 0usize;
    let mut matched: Vec<LoggedMsgSummary> = Vec::new();

    for e in base_entries {
        let preview = e.display_content();
        if !q.is_empty() {
            let author_hit = e.author.to_ascii_lowercase().contains(&q);
            let content_hit = e.latest_raw.to_ascii_lowercase().contains(&q)
                || preview.to_ascii_lowercase().contains(&q);
            let edit_hit = e
                .edit_history
                .iter()
                .any(|h| h.content.to_ascii_lowercase().contains(&q));
            let att_hit = e
                .deleted_attachments
                .iter()
                .any(|a| a.filename.to_ascii_lowercase().contains(&q));
            let id_hit = e.channel_id.contains(&q) || e.msg_id.contains(&q);
            if !author_hit && !content_hit && !edit_hit && !att_hit && !id_hit {
                continue;
            }
        }

        all_count += 1;
        if e.deleted {
            deleted_count += 1;
        }
        if !e.edit_history.is_empty() {
            edited_count += 1;
        }
        if !e.deleted_attachments.is_empty() {
            att_count += 1;
        }

        let pass = match filter {
            HistoryFilter::All => true,
            HistoryFilter::Deleted => e.deleted,
            HistoryFilter::Edited => !e.edit_history.is_empty(),
            HistoryFilter::Attachments => !e.deleted_attachments.is_empty(),
        };
        if !pass {
            continue;
        }

        let last_ts = e.last_event_unix();
        matched.push(LoggedMsgSummary {
            channel_id: e.channel_id.clone(),
            msg_id: e.msg_id.clone(),
            guild_id: e.guild_id.clone(),
            author: e.author.clone(),
            author_id: e.author_id.clone(),
            is_bot: e.is_bot,
            latest_raw: e.latest_raw.clone(),
            display_content: preview,
            edit_history: e
                .edit_history
                .iter()
                .map(|h| LoggedEditSummary {
                    content: h.content.clone(),
                    timestamp_unix: h.timestamp_unix,
                    time_label: format_hhmm(h.timestamp_unix),
                })
                .collect(),
            deleted_attachments: e
                .deleted_attachments
                .iter()
                .map(|a| a.filename.clone())
                .collect(),
            deleted: e.deleted,
            deleted_at_unix: e.deleted_at_unix,
            last_event_unix: last_ts,
            event_time_label: format_date_hhmm(last_ts),
        });
    }

    let ps = page_size.max(1);
    let filtered_total = matched.len();
    let total_pages = filtered_total.div_ceil(ps).max(1);
    let clamped_page = page.min(total_pages - 1);
    let start = clamped_page * ps;
    let end = (start + ps).min(filtered_total);
    let items = if start < end {
        matched[start..end].to_vec()
    } else {
        Vec::new()
    };

    HistoryPage {
        items,
        page: clamped_page,
        total_pages,
        filtered_total,
        all_count,
        deleted_count,
        edited_count,
        att_count,
    }
}

/// Formats a single logged message entry cleanly for clipboard copy or text export.
pub fn format_entry_for_clipboard(item: &LoggedMsgSummary) -> String {
    let mut out = String::new();
    let tag = match (item.deleted, !item.edit_history.is_empty()) {
        (true, true) => "DELETED + EDITED",
        (true, false) => "DELETED",
        (false, true) => "EDITED",
        (false, false) => "ATTACHMENT",
    };
    let who = if item.author.is_empty() { "unknown" } else { &item.author };
    let ts = if item.event_time_label.is_empty() {
        String::new()
    } else {
        format!(" @ {}", item.event_time_label)
    };
    out.push_str(&format!(
        "[{tag}] {who}{ts} (channel={} msg={})\n",
        item.channel_id, item.msg_id
    ));
    for (i, v) in item.edit_history.iter().enumerate() {
        let vt = if v.time_label.is_empty() {
            String::new()
        } else {
            format!(" ({})", v.time_label)
        };
        out.push_str(&format!("  v{}{vt}: {}\n", i + 1, v.content));
    }
    let body = if item.latest_raw.is_empty() {
        &item.display_content
    } else {
        &item.latest_raw
    };
    out.push_str(&format!("  current: {body}\n"));
    if !item.deleted_attachments.is_empty() {
        out.push_str(&format!(
            "  deleted attachments: {}\n",
            item.deleted_attachments.join(", ")
        ));
    }
    out
}

/// Exports all real logged messages (newest first) to a readable `.txt` file on Desktop.
pub fn export_logs_to_desktop(hide_bots: bool) -> Result<(PathBuf, usize), String> {
    let page = query_logged_messages(HistoryFilter::All, hide_bots, "", 0, MAX_PERSISTED_MESSAGES);
    if page.items.is_empty() {
        return Err("No logged messages to export.".into());
    }
    let desktop = std::env::var("USERPROFILE")
        .map(|p| PathBuf::from(p).join("Desktop"))
        .unwrap_or_else(|_| crate::dll_dir());
    let _ = fs::create_dir_all(&desktop);
    let out_path = desktop.join("Leetcord-MessageLogs.txt");
    let mut txt = format!(
        "# Leetcord Message Logger Export ({} entries)\n\n",
        page.items.len()
    );
    for item in &page.items {
        txt.push_str(&format_entry_for_clipboard(item));
        txt.push('\n');
    }
    fs::write(&out_path, txt).map_err(|e| format!("Export failed: {e}"))?;
    Ok((out_path, page.items.len()))
}

/// Removes a single message's logged history from memory and persistent disk store.
pub fn remove_logged_message(channel_id: &str, msg_id: &str) -> bool {
    let removed = if let Ok(mut c) = cache().lock() {
        let key = (channel_id.to_string(), msg_id.to_string());
        if let Some(entry) = c.map.remove(&key) {
            c.order.retain(|k| k != &key);
            if let Ok(id_num) = msg_id.parse::<u64>() {
                c.by_id.remove(&id_num);
            }
            if entry.is_persistable() {
                if entry.deleted {
                    let prev = DELETED_COUNT.load(Ordering::Relaxed);
                    if prev > 0 {
                        DELETED_COUNT.store(prev - 1, Ordering::Relaxed);
                    }
                }
                if !entry.edit_history.is_empty() {
                    let prev = EDITED_COUNT.load(Ordering::Relaxed);
                    EDITED_COUNT.store(
                        prev.saturating_sub(entry.edit_history.len() as u64),
                        Ordering::Relaxed,
                    );
                }
            }
            true
        } else {
            false
        }
    } else {
        false
    };
    if removed {
        save_store_to_disk();
    }
    removed
}

/// Clears ALL logged deleted/edited history from memory and disk store (matches "Clear Message Log").
pub fn clear_all_logs() {
    if let Ok(mut c) = cache().lock() {
        let c = &mut *c;
        c.map.retain(|_, v| !v.has_history());
        let map = &c.map;
        c.order.retain(|k| map.contains_key(k));
        c.by_id.retain(|_, key| map.contains_key(key));
    }
    DELETED_COUNT.store(0, Ordering::Relaxed);
    EDITED_COUNT.store(0, Ordering::Relaxed);
    DELETED_ATT_COUNT.store(0, Ordering::Relaxed);
    PERSISTED_COUNT.store(0, Ordering::Relaxed);
    save_store_to_disk();
    crate::log_line("[msglog] Cleared all saved message logs.");
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Formats a Unix timestamp in the user's **local** timezone (`HH:MM`) via Win32 FFI
/// so it matches Discord's chat timestamps exactly.
fn format_hhmm(ts_unix: u64) -> String {
    if ts_unix == 0 {
        return String::new();
    }
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        lo: u32,
        hi: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        dow: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn FileTimeToLocalFileTime(src: *const FileTime, dst: *mut FileTime) -> i32;
        fn FileTimeToSystemTime(src: *const FileTime, dst: *mut SystemTimeWin) -> i32;
    }
    // Windows FILETIME epoch is 1601-01-01 (11,644,473,600s before Unix epoch), in 100ns ticks.
    let ticks = ts_unix
        .saturating_add(11_644_473_600)
        .saturating_mul(10_000_000);
    let ft_utc = FileTime {
        lo: (ticks & 0xFFFF_FFFF) as u32,
        hi: (ticks >> 32) as u32,
    };
    let mut ft_local = FileTime::default();
    let mut st = SystemTimeWin::default();
    unsafe {
        if FileTimeToLocalFileTime(&ft_utc, &mut ft_local) != 0
            && FileTimeToSystemTime(&ft_local, &mut st) != 0
        {
            return format!("{:02}:{:02}", st.hour, st.minute);
        }
    }
    let secs_of_day = ts_unix % 86_400;
    format!("{:02}:{:02}", secs_of_day / 3600, (secs_of_day % 3600) / 60)
}

/// Formats a Unix timestamp in the user's **local** timezone (`MM-DD HH:MM`, or `HH:MM` if today).
fn format_date_hhmm(ts_unix: u64) -> String {
    if ts_unix == 0 {
        return String::new();
    }
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        lo: u32,
        hi: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        dow: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn FileTimeToLocalFileTime(src: *const FileTime, dst: *mut FileTime) -> i32;
        fn FileTimeToSystemTime(src: *const FileTime, dst: *mut SystemTimeWin) -> i32;
        fn GetLocalTime(st: *mut SystemTimeWin);
    }
    let ticks = ts_unix
        .saturating_add(11_644_473_600)
        .saturating_mul(10_000_000);
    let ft_utc = FileTime {
        lo: (ticks & 0xFFFF_FFFF) as u32,
        hi: (ticks >> 32) as u32,
    };
    let mut ft_local = FileTime::default();
    let mut st = SystemTimeWin::default();
    let mut today = SystemTimeWin::default();
    unsafe {
        GetLocalTime(&mut today);
        if FileTimeToLocalFileTime(&ft_utc, &mut ft_local) != 0
            && FileTimeToSystemTime(&ft_local, &mut st) != 0
        {
            if st.year == today.year && st.month == today.month && st.day == today.day {
                return format!("{:02}:{:02}", st.hour, st.minute);
            }
            return format!(
                "{:02}-{:02} {:02}:{:02}",
                st.month, st.day, st.hour, st.minute
            );
        }
    }
    format_hhmm(ts_unix)
}

/// Extracts a readable fallback preview when `content` is empty (embed-only bots, image-only, stickers).
fn extract_rich_preview_from_json(raw_json: &str) -> Option<String> {
    if raw_json.is_empty() {
        return None;
    }
    // Check embeds array first
    if let Some(emb_pos) = raw_json.find("\"embeds\":[") {
        let sub = &raw_json[emb_pos + "\"embeds\":[".len()..];
        if let Some(obj_start) = sub.find('{') {
            let b = sub.as_bytes();
            let obj_end = skip_json_value(b, obj_start);
            if let Some(obj) = sub.get(obj_start..obj_end) {
                let title = json_field_str(obj, "title").unwrap_or_default();
                let desc = json_field_str(obj, "description").unwrap_or_default();
                let t = title.trim();
                let d = desc.trim().replace('\n', " ");
                if !t.is_empty() && !d.is_empty() {
                    return Some(format!("[Embed] {t} — {d}"));
                } else if !t.is_empty() {
                    return Some(format!("[Embed] {t}"));
                } else if !d.is_empty() {
                    return Some(format!("[Embed] {d}"));
                }
            }
        }
    }
    // Check attachments in raw JSON
    if let Some(atts) = json_field_attachments(raw_json) {
        if !atts.is_empty() {
            let names: Vec<&str> = atts.iter().map(|a| a.filename.as_str()).collect();
            return Some(format!("[Attachment: {}]", names.join(", ")));
        }
    }
    // Check sticker_items
    if let Some(st_pos) = raw_json.find("\"sticker_items\":[") {
        let sub = &raw_json[st_pos + "\"sticker_items\":[".len()..];
        if let Some(obj_start) = sub.find('{') {
            let b = sub.as_bytes();
            let obj_end = skip_json_value(b, obj_start);
            if let Some(obj) = sub.get(obj_start..obj_end) {
                if let Some(name) = json_field_str(obj, "name") {
                    if !name.is_empty() {
                        return Some(format!("[Sticker: {name}]"));
                    }
                }
            }
        }
    }
    None
}

// ============================================================================
// Client-Only Message Cache (fast `u64` lookup for render thread!)
// ============================================================================

#[derive(Clone, Debug)]
struct EditVersion {
    content: String,
    timestamp_unix: u64,
}

#[derive(Clone, Debug)]
struct CachedMsg {
    channel_id: String,
    msg_id: String,
    guild_id: String,
    author: String,
    author_id: String,
    is_bot: bool,
    is_ephemeral: bool,
    nonce: String,
    /// Latest raw content received from Discord (never modified).
    latest_raw: String,
    /// Ordered list of previous raw versions before each edit (with Unix timestamps).
    edit_history: Vec<EditVersion>,
    /// Current attachments present on the message.
    attachments: Vec<LoggedAttachment>,
    /// Attachments that were deleted during an edit or message deletion.
    deleted_attachments: Vec<LoggedAttachment>,
    /// Original raw `MESSAGE_CREATE` JSON payload (used to restore deleted messages after restart).
    raw_create_json: String,
    deleted: bool,
    deleted_at_unix: u64,
}

impl CachedMsg {
    fn has_history(&self) -> bool {
        self.deleted || !self.edit_history.is_empty() || !self.deleted_attachments.is_empty()
    }

    /// True if this message has real content/metadata worth saving to disk and showing
    /// in the History Viewer (filters out empty scrollback stubs that can't be replayed).
    fn is_persistable(&self) -> bool {
        self.has_history()
            && (!self.latest_raw.is_empty()
                || !self.edit_history.is_empty()
                || !self.deleted_attachments.is_empty()
                || !self.raw_create_json.is_empty())
    }

    fn last_event_unix(&self) -> u64 {
        let last_edit = self
            .edit_history
            .last()
            .map(|e| e.timestamp_unix)
            .unwrap_or(0);
        self.deleted_at_unix.max(last_edit)
    }

    fn display_content(&self) -> String {
        if !self.latest_raw.is_empty() {
            return self.latest_raw.clone();
        }
        if let Some(rich) = extract_rich_preview_from_json(&self.raw_create_json) {
            return rich;
        }
        if !self.attachments.is_empty() {
            let names: Vec<&str> = self.attachments.iter().map(|a| a.filename.as_str()).collect();
            return format!("[Attachment: {}]", names.join(", "));
        }
        if !self.deleted_attachments.is_empty() {
            let names: Vec<&str> = self
                .deleted_attachments
                .iter()
                .map(|a| a.filename.as_str())
                .collect();
            return format!("[Deleted attachment: {}]", names.join(", "));
        }
        "[Empty message]".to_string()
    }
}

struct MessageCache {
    map: HashMap<(String, String), CachedMsg>,
    /// Fast `msg_id (u64) -> (channel_id, msg_id)` index for 10ns lookup on the GPUI render thread!
    by_id: HashMap<u64, (String, String)>,
    /// `(channel_id, nonce) -> msg_id` for Illegalcord's `normalizeNonce` anti-bypass check.
    nonces: HashMap<(String, String), String>,
    order: VecDeque<(String, String)>,
}

impl MessageCache {
    fn new() -> Self {
        Self {
            map: HashMap::with_capacity(512),
            by_id: HashMap::with_capacity(512),
            nonces: HashMap::with_capacity(256),
            order: VecDeque::with_capacity(512),
        }
    }

    fn evict_if_full(&mut self) {
        if self.order.len() < MAX_CACHED_MESSAGES {
            return;
        }
        // Prefer evicting the oldest NON-notable message so saved deletes/edits are never lost!
        let evict_idx = self
            .order
            .iter()
            .position(|k| self.map.get(k).map(|m| !m.has_history()).unwrap_or(true))
            .unwrap_or(0);
        if let Some(oldest) = self.order.remove(evict_idx) {
            if let Some(removed) = self.map.remove(&oldest) {
                if let Ok(id_num) = removed.msg_id.parse::<u64>() {
                    self.by_id.remove(&id_num);
                }
                if !removed.nonce.is_empty() {
                    self.nonces.remove(&(removed.channel_id, removed.nonce));
                }
            }
        }
    }

    fn index_key(&mut self, msg_id: &str, key: &(String, String)) {
        if let Ok(id_num) = msg_id.parse::<u64>() {
            self.by_id.insert(id_num, key.clone());
        }
    }

    fn lookup_notable_by_u64(&self, id_num: u64) -> Option<CachedMsg> {
        let key = self.by_id.get(&id_num)?;
        let entry = self.map.get(key)?;
        if entry.has_history() {
            Some(entry.clone())
        } else {
            None
        }
    }

    /// Checks Illegalcord's `normalizeNonce` rule:
    /// returns `true` if another user reused an existing message's nonce/id in `channel_id`.
    fn is_spoofed_nonce(&self, channel_id: &str, msg_id: &str, nonce: &str, author_id: &str) -> bool {
        if nonce.is_empty() {
            return false;
        }
        let my_id = current_self_id();
        if !my_id.is_empty() && author_id == my_id {
            return false;
        }
        if let Some(existing) = self.map.get(&(channel_id.to_string(), nonce.to_string())) {
            if existing.msg_id != msg_id {
                return true;
            }
        }
        if let Some(prev_id) = self.nonces.get(&(channel_id.to_string(), nonce.to_string())) {
            if prev_id != msg_id {
                return true;
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_created(
        &mut self,
        channel_id: String,
        msg_id: String,
        guild_id: Option<String>,
        author: Option<String>,
        author_id: Option<String>,
        is_bot: bool,
        is_ephemeral: bool,
        nonce: Option<String>,
        content: String,
        attachments: Vec<LoggedAttachment>,
        raw_json: String,
    ) {
        let key = (channel_id.clone(), msg_id.clone());
        let nonce_str = nonce.unwrap_or_default();
        if !nonce_str.is_empty() {
            self.nonces
                .insert((channel_id.clone(), nonce_str.clone()), msg_id.clone());
        }
        self.index_key(&msg_id, &key);
        if let Some(existing) = self.map.get_mut(&key) {
            existing.latest_raw = content;
            if let Some(g) = guild_id {
                if !g.is_empty() {
                    existing.guild_id = g;
                }
            }
            if let Some(a) = author {
                if !a.is_empty() {
                    existing.author = a;
                }
            }
            if let Some(aid) = author_id {
                if !aid.is_empty() {
                    existing.author_id = aid;
                }
            }
            existing.is_bot = existing.is_bot || is_bot;
            existing.is_ephemeral = existing.is_ephemeral || is_ephemeral;
            if !attachments.is_empty() {
                existing.attachments = attachments;
            }
            if existing.raw_create_json.is_empty() {
                existing.raw_create_json = raw_json;
            }
            return;
        }
        self.evict_if_full();
        self.order.push_back(key.clone());
        self.map.insert(
            key,
            CachedMsg {
                channel_id,
                msg_id,
                guild_id: guild_id.unwrap_or_default(),
                author: author.unwrap_or_default(),
                author_id: author_id.unwrap_or_default(),
                is_bot,
                is_ephemeral,
                nonce: nonce_str,
                latest_raw: content,
                edit_history: Vec::new(),
                attachments,
                deleted_attachments: Vec::new(),
                raw_create_json: raw_json,
                deleted: false,
                deleted_at_unix: 0,
            },
        );
    }

    /// Records a real `MESSAGE_UPDATE` into client-only history (never mutates Discord's JSON!).
    /// Returns `(is_new_edit, newly_deleted_atts, prev_raw)`.
    #[allow(clippy::too_many_arguments)]
    fn record_update(
        &mut self,
        channel_id: String,
        msg_id: String,
        guild_id: Option<String>,
        author: Option<String>,
        author_id: Option<String>,
        is_bot: bool,
        is_ephemeral: bool,
        new_raw: Option<String>,
        new_attachments: Option<Vec<LoggedAttachment>>,
        edit_ts_unix: u64,
        cfg: &LeetcordConfig,
    ) -> (bool, usize, String) {
        let key = (channel_id.clone(), msg_id.clone());
        self.index_key(&msg_id, &key);
        if let Some(existing) = self.map.get_mut(&key) {
            if let Some(g) = guild_id {
                if !g.is_empty() {
                    existing.guild_id = g;
                }
            }
            if let Some(a) = author {
                if !a.is_empty() {
                    existing.author = a;
                }
            }
            if let Some(aid) = author_id {
                if !aid.is_empty() {
                    existing.author_id = aid;
                }
            }
            existing.is_bot = existing.is_bot || is_bot;
            existing.is_ephemeral = existing.is_ephemeral || is_ephemeral;

            if should_ignore_msg(existing, true, cfg) {
                if let Some(nr) = new_raw {
                    existing.latest_raw = nr;
                }
                if let Some(na) = new_attachments {
                    existing.attachments = na;
                }
                return (false, 0, String::new());
            }

            let mut is_new_edit = false;
            let mut prev_raw = String::new();
            let mut newly_deleted_atts = 0usize;

            if cfg.msglog_log_deleted_attachments {
                if let Some(ref incoming_atts) = new_attachments {
                    for old_att in &existing.attachments {
                        let still_present = incoming_atts.iter().any(|a| a.id == old_att.id);
                        if !still_present
                            && !existing
                                .deleted_attachments
                                .iter()
                                .any(|d| d.id == old_att.id)
                        {
                            let mut d = old_att.clone();
                            d.deleted = true;
                            existing.deleted_attachments.push(d);
                            newly_deleted_atts += 1;
                        }
                    }
                    existing.attachments = incoming_atts.clone();
                }
            } else if let Some(na) = new_attachments {
                existing.attachments = na;
            }

            if let Some(nr) = new_raw {
                if existing.latest_raw != nr {
                    prev_raw = existing.latest_raw.clone();
                    if !prev_raw.is_empty() {
                        existing.edit_history.push(EditVersion {
                            content: prev_raw.clone(),
                            timestamp_unix: if edit_ts_unix != 0 {
                                edit_ts_unix
                            } else {
                                now_unix()
                            },
                        });
                        if existing.edit_history.len() > MAX_EDIT_VERSIONS {
                            existing.edit_history.remove(0);
                        }
                        is_new_edit = true;
                    }
                    existing.latest_raw = nr;
                }
            }

            return (is_new_edit, newly_deleted_atts, prev_raw);
        }

        if let Some(nr) = new_raw {
            self.evict_if_full();
            self.order.push_back(key.clone());
            self.map.insert(
                key,
                CachedMsg {
                    channel_id,
                    msg_id,
                    guild_id: guild_id.unwrap_or_default(),
                    author: author.unwrap_or_default(),
                    author_id: author_id.unwrap_or_default(),
                    is_bot,
                    is_ephemeral,
                    nonce: String::new(),
                    latest_raw: nr,
                    edit_history: Vec::new(),
                    attachments: new_attachments.unwrap_or_default(),
                    deleted_attachments: Vec::new(),
                    raw_create_json: String::new(),
                    deleted: false,
                    deleted_at_unix: 0,
                },
            );
        }
        (false, 0, String::new())
    }

    fn get_cloned(&self, channel_id: &str, msg_id: &str) -> Option<CachedMsg> {
        self.map
            .get(&(channel_id.to_string(), msg_id.to_string()))
            .cloned()
    }

    /// Marks either a cached message OR an uncached scrollback message as deleted so our
    /// client-only GPUI renderer immediately styles it red & adds `[deleted]`!
    fn mark_deleted(
        &mut self,
        channel_id: &str,
        msg_id: &str,
        guild_id: Option<&str>,
        log_deleted_attachments: bool,
    ) -> (CachedMsg, bool, usize) {
        let key = (channel_id.to_string(), msg_id.to_string());
        self.index_key(msg_id, &key);
        if let Some(entry) = self.map.get_mut(&key) {
            if let Some(g) = guild_id {
                if !g.is_empty() && entry.guild_id.is_empty() {
                    entry.guild_id = g.to_string();
                }
            }
            let already_deleted = entry.deleted;
            let mut newly_deleted_atts = 0usize;
            if !already_deleted {
                entry.deleted = true;
                entry.deleted_at_unix = now_unix();
                if log_deleted_attachments {
                    for att in &entry.attachments {
                        if !entry.deleted_attachments.iter().any(|d| d.id == att.id) {
                            let mut d = att.clone();
                            d.deleted = true;
                            entry.deleted_attachments.push(d);
                            newly_deleted_atts += 1;
                        }
                    }
                }
            }
            return (entry.clone(), already_deleted, newly_deleted_atts);
        }

        // Scrollback message loaded before Leetcord attached: insert a lightweight deleted stub
        // so `render_message_row` still styles it in native Danger Red / Overlay purely client-side!
        self.evict_if_full();
        let stub = CachedMsg {
            channel_id: channel_id.to_string(),
            msg_id: msg_id.to_string(),
            guild_id: guild_id.unwrap_or("").to_string(),
            author: String::new(),
            author_id: String::new(),
            is_bot: false,
            is_ephemeral: false,
            nonce: String::new(),
            latest_raw: String::new(),
            edit_history: Vec::new(),
            attachments: Vec::new(),
            deleted_attachments: Vec::new(),
            raw_create_json: String::new(),
            deleted: true,
            deleted_at_unix: now_unix(),
        };
        self.order.push_back(key.clone());
        self.map.insert(key, stub.clone());
        (stub, false, 0)
    }

    fn notable_entries(&self) -> Vec<CachedMsg> {
        let mut out: Vec<CachedMsg> = self
            .map
            .values()
            .filter(|e| e.is_persistable())
            .cloned()
            .collect();
        // Keep chronological order on disk (oldest first) so the newest `MAX_PERSISTED_MESSAGES` survive truncation
        out.sort_by(|a, b| {
            a.last_event_unix()
                .cmp(&b.last_event_unix())
                .then_with(|| a.msg_id.len().cmp(&b.msg_id.len()))
                .then_with(|| a.msg_id.cmp(&b.msg_id))
        });
        if out.len() > MAX_PERSISTED_MESSAGES {
            let drain = out.len() - MAX_PERSISTED_MESSAGES;
            out.drain(..drain);
        }
        out
    }
}

fn cache() -> &'static Mutex<MessageCache> {
    MSG_CACHE.get_or_init(|| Mutex::new(MessageCache::new()))
}

/// Exact port of Illegalcord's `shouldIgnore(message, isEdit)` filter logic.
fn should_ignore_msg(msg: &CachedMsg, is_edit: bool, cfg: &LeetcordConfig) -> bool {
    if msg.is_ephemeral {
        return true;
    }
    if is_edit {
        if !cfg.msglog_log_edits {
            return true;
        }
    } else if !cfg.msglog_log_deletes {
        return true;
    }
    if cfg.msglog_ignore_bots && msg.is_bot {
        return true;
    }
    let my_id = current_self_id();
    if !my_id.is_empty() && !msg.author_id.is_empty() && msg.author_id == my_id {
        if cfg.msglog_ignore_self {
            return true;
        }
        if is_edit && cfg.msglog_ignore_self_edits {
            return true;
        }
    }
    if config::id_in_csv(&cfg.msglog_ignore_users, &msg.author_id) {
        return true;
    }
    if config::id_in_csv(&cfg.msglog_ignore_channels, &msg.channel_id) {
        return true;
    }
    if config::id_in_csv(&cfg.msglog_ignore_guilds, &msg.guild_id) {
        return true;
    }
    false
}

fn should_ignore_uncached_delete(channel_id: &str, guild_id: Option<&str>, cfg: &LeetcordConfig) -> bool {
    if !cfg.msglog_log_deletes {
        return true;
    }
    if config::id_in_csv(&cfg.msglog_ignore_channels, channel_id) {
        return true;
    }
    if let Some(g) = guild_id {
        if config::id_in_csv(&cfg.msglog_ignore_guilds, g) {
            return true;
        }
    }
    false
}

// ============================================================================
// Persistent Disk Store v2 (`leetcord_msglog_store.txt`, reads v1 & v2)
// ============================================================================

fn serialize_store(entries: &[CachedMsg]) -> String {
    let mut out = String::from("# Leetcord Message Logger Persistent Store v2\n");
    let enc = |s: &str| escape_json_str(s).replace('|', "\\u007c");
    for e in entries {
        let hist: Vec<String> = e
            .edit_history
            .iter()
            .map(|h| format!("{}\u{001E}{}", h.timestamp_unix, h.content))
            .collect();
        let hist_joined = hist.join("\u{001F}");

        let atts: Vec<String> = e
            .deleted_attachments
            .iter()
            .map(|a| format!("{}\u{001E}{}\u{001E}{}", a.id, a.filename, a.url))
            .collect();
        let atts_joined = atts.join("\u{001F}");

        out.push_str(&format!(
            "MSG2|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}\n",
            enc(&e.channel_id),
            enc(&e.msg_id),
            enc(&e.guild_id),
            if e.deleted { 1 } else { 0 },
            e.deleted_at_unix,
            enc(&e.author),
            enc(&e.author_id),
            if e.is_bot { 1 } else { 0 },
            enc(&e.latest_raw),
            enc(&hist_joined),
            enc(&atts_joined),
            enc(&e.raw_create_json),
        ));
    }
    out
}

fn unescape_field(raw: &str) -> String {
    let wrapped = format!("\"{raw}\"");
    parse_json_str(wrapped.as_bytes(), 0)
        .map(|(s, _)| s)
        .unwrap_or_else(|| raw.to_string())
}

fn deserialize_store(text: &str) -> Vec<CachedMsg> {
    let mut out = Vec::new();
    for line in text.lines() {
        if line.starts_with("MSG2|") {
            let parts: Vec<&str> = line.splitn(13, '|').collect();
            if parts.len() != 13 {
                continue;
            }
            let channel_id = unescape_field(parts[1]);
            let msg_id = unescape_field(parts[2]);
            let guild_id = unescape_field(parts[3]);
            let deleted = parts[4] == "1";
            let deleted_at_unix = parts[5].parse::<u64>().unwrap_or(0);
            let author = unescape_field(parts[6]);
            let author_id = unescape_field(parts[7]);
            let is_bot = parts[8] == "1";
            let latest_raw = unescape_field(parts[9]);
            let hist_joined = unescape_field(parts[10]);
            let atts_joined = unescape_field(parts[11]);
            let raw_create_json = unescape_field(parts[12]);

            let edit_history: Vec<EditVersion> = if hist_joined.is_empty() {
                Vec::new()
            } else {
                hist_joined
                    .split('\u{001F}')
                    .map(|item| {
                        if let Some((ts_s, content)) = item.split_once('\u{001E}') {
                            EditVersion {
                                timestamp_unix: ts_s.parse::<u64>().unwrap_or(0),
                                content: content.to_string(),
                            }
                        } else {
                            EditVersion {
                                timestamp_unix: 0,
                                content: item.to_string(),
                            }
                        }
                    })
                    .collect()
            };

            let deleted_attachments: Vec<LoggedAttachment> = if atts_joined.is_empty() {
                Vec::new()
            } else {
                atts_joined
                    .split('\u{001F}')
                    .filter_map(|item| {
                        let mut sp = item.splitn(3, '\u{001E}');
                        let id = sp.next()?.to_string();
                        let filename = sp.next()?.to_string();
                        let url = sp.next().unwrap_or("").to_string();
                        Some(LoggedAttachment {
                            id,
                            filename,
                            url,
                            deleted: true,
                        })
                    })
                    .collect()
            };

            if !channel_id.is_empty() && !msg_id.is_empty() {
                out.push(CachedMsg {
                    channel_id,
                    msg_id,
                    guild_id,
                    author,
                    author_id,
                    is_bot,
                    is_ephemeral: false,
                    nonce: String::new(),
                    latest_raw,
                    edit_history,
                    attachments: Vec::new(),
                    deleted_attachments,
                    raw_create_json,
                    deleted,
                    deleted_at_unix,
                });
            }
        } else if line.starts_with("MSG|") {
            let parts: Vec<&str> = line.splitn(9, '|').collect();
            if parts.len() != 9 {
                continue;
            }
            let channel_id = unescape_field(parts[1]);
            let msg_id = unescape_field(parts[2]);
            let guild_id = unescape_field(parts[3]);
            let deleted = parts[4] == "1";
            let author = unescape_field(parts[5]);
            let latest_raw = unescape_field(parts[6]);
            let hist_joined = unescape_field(parts[7]);
            let raw_create_json = unescape_field(parts[8]);
            let edit_history: Vec<EditVersion> = if hist_joined.is_empty() {
                Vec::new()
            } else {
                hist_joined
                    .split('\u{001F}')
                    .map(|s| EditVersion {
                        timestamp_unix: 0,
                        content: s.to_string(),
                    })
                    .collect()
            };
            if !channel_id.is_empty() && !msg_id.is_empty() {
                out.push(CachedMsg {
                    channel_id,
                    msg_id,
                    guild_id,
                    author,
                    author_id: String::new(),
                    is_bot: false,
                    is_ephemeral: false,
                    nonce: String::new(),
                    latest_raw,
                    edit_history,
                    attachments: Vec::new(),
                    deleted_attachments: Vec::new(),
                    raw_create_json,
                    deleted,
                    deleted_at_unix: 0,
                });
            }
        }
    }
    out
}

fn save_store_to_disk() {
    let Some(path) = STORE_PATH.get() else {
        return;
    };
    let entries = match cache().lock() {
        Ok(c) => c.notable_entries(),
        Err(_) => return,
    };
    PERSISTED_COUNT.store(entries.len() as u64, Ordering::Relaxed);
    let data = serialize_store(&entries);
    // Atomic temp-file write + rename prevents corruption across concurrent processes or crashes
    let tmp = path.with_extension("txt.tmp");
    if fs::write(&tmp, &data).is_ok() {
        if fs::rename(&tmp, path).is_err() {
            let _ = fs::write(path, &data);
            let _ = fs::remove_file(&tmp);
        }
    } else {
        let _ = fs::write(path, &data);
    }
}

pub fn store_path() -> Option<PathBuf> {
    STORE_PATH.get().cloned()
}

pub fn reload_from_disk() {
    if let Some(p) = STORE_PATH.get().cloned() {
        load_store_from_disk(p);
    }
}

fn load_store_from_disk(path: PathBuf) {
    let _ = STORE_PATH.set(path.clone());
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    let loaded = deserialize_store(&text);
    if loaded.is_empty() {
        return;
    }
    let mut del_n = 0u64;
    let mut edt_n = 0u64;
    let mut att_n = 0u64;
    let mut dropped_empty = 0usize;
    if let Ok(mut c) = cache().lock() {
        for e in loaded {
            if !e.is_persistable() {
                dropped_empty += 1;
                continue;
            }
            if e.deleted {
                del_n += 1;
            }
            edt_n += e.edit_history.len() as u64;
            att_n += e.deleted_attachments.len() as u64;
            let key = (e.channel_id.clone(), e.msg_id.clone());
            c.index_key(&e.msg_id, &key);
            if !c.map.contains_key(&key) {
                c.order.push_back(key.clone());
            }
            c.map.insert(key, e);
        }
        let n = c.notable_entries().len() as u64;
        PERSISTED_COUNT.store(n, Ordering::Relaxed);
    }
    DELETED_COUNT.store(del_n, Ordering::Relaxed);
    EDITED_COUNT.store(edt_n, Ordering::Relaxed);
    DELETED_ATT_COUNT.store(att_n, Ordering::Relaxed);
    PENDING_RESTORE.store(true, Ordering::Release);
    if dropped_empty > 0 {
        // Self-clean legacy empty scrollback stubs from the store file immediately
        save_store_to_disk();
    }
    crate::log_line(&format!(
        "[msglog] Loaded persistent store ({del_n} deleted, {edt_n} edits, {att_n} deleted attachments, pruned {dropped_empty} empty stubs) from {}",
        path.display()
    ));
}

/// Replays saved **deleted** messages into `libdiscord` using their 100% RAW UNMODIFIED
/// `MESSAGE_CREATE` JSON so they reappear after a restart; all red/diff/badge styling is
/// applied purely client-side inside `detour_render_message_row`!
/// (Saved edited messages don't need replay at all — `MSG_CACHE` already holds their history!)
unsafe fn maybe_replay_persisted_logs(state: *mut u8, change_set: *mut u8) {
    if !PENDING_RESTORE.swap(false, Ordering::AcqRel) {
        return;
    }
    let cfg = config::get();
    if !cfg.msglog_enabled {
        return;
    }
    let orig_create_addr = ORIG_MSG_CREATE.load(Ordering::Acquire);
    if orig_create_addr == 0 {
        return;
    }
    let entries = match cache().lock() {
        Ok(c) => c.notable_entries(),
        Err(_) => return,
    };
    if entries.is_empty() {
        return;
    }

    let orig_create: FnDispatchHandler = std::mem::transmute(orig_create_addr);
    let create_name = b"MESSAGE_CREATE";
    let mut restored_del = 0u32;

    IN_SYNTHETIC_EVENT.with(|f| f.set(true));
    for e in &entries {
        if e.deleted && !e.raw_create_json.is_empty() {
            let ev = DispatchEvent {
                name_ptr: create_name.as_ptr(),
                name_len: create_name.len(),
                json_ptr: e.raw_create_json.as_ptr(),
                json_len: e.raw_create_json.len(),
            };
            let mut out_buf = [0u8; 160];
            let _ = orig_create(out_buf.as_mut_ptr(), state, &ev, change_set);
            if *(out_buf.as_ptr() as *const i64) == -2 {
                restored_del += 1;
            }
        }
    }
    IN_SYNTHETIC_EVENT.with(|f| f.set(false));

    if restored_del > 0 {
        crate::log_line(&format!(
            "[msglog] Restored {restored_del} saved deleted messages (100% raw unmodified content)."
        ));
    }
}

// ============================================================================
// 100% Client-Only Native GPUI `BoxedDiv` Builder (Zero `message.content` Mutation!)
// ============================================================================

unsafe fn boxed_new() -> *mut u8 {
    let f: unsafe extern "C" fn() -> *mut u8 =
        std::mem::transmute(FN_NEW_BOXED_DIV.load(Ordering::Acquire));
    f()
}

unsafe fn boxed_call_1(slot: &AtomicUsize, node: *mut u8) -> *mut u8 {
    let addr = slot.load(Ordering::Acquire);
    if addr == 0 || node.is_null() {
        return node;
    }
    let f: unsafe extern "C" fn(*mut u8) -> *mut u8 = std::mem::transmute(addr);
    f(node)
}

unsafe fn boxed_call_hsla(slot: &AtomicUsize, node: *mut u8, rgba: u32) -> *mut u8 {
    let addr = slot.load(Ordering::Acquire);
    if addr == 0 || node.is_null() {
        return node;
    }
    let hsla = gpui::rgba_to_hsla(rgba);
    let f: unsafe extern "C" fn(*mut u8, *const [f32; 4]) -> *mut u8 = std::mem::transmute(addr);
    f(node, &hsla)
}

unsafe fn boxed_call_f32(slot: &AtomicUsize, node: *mut u8, val: f32) -> *mut u8 {
    let addr = slot.load(Ordering::Acquire);
    if addr == 0 || node.is_null() {
        return node;
    }
    let f: unsafe extern "C" fn(*mut u8, f32) -> *mut u8 = std::mem::transmute(addr);
    f(node, val)
}

unsafe fn boxed_push_child(parent: *mut u8, child: *mut u8) -> *mut u8 {
    let addr = FN_BOXED_PUSH_CHILD.load(Ordering::Acquire);
    if addr == 0 || parent.is_null() || child.is_null() {
        return parent;
    }
    let f: unsafe extern "C" fn(*mut u8, *mut u8) -> *mut u8 = std::mem::transmute(addr);
    let ret = f(parent, child);
    if !ret.is_null() { ret } else { parent }
}

unsafe fn boxed_push_text(parent: *mut u8, text: &str) -> *mut u8 {
    let addr = FN_BOXED_PUSH_TEXT.load(Ordering::Acquire);
    if addr == 0 || parent.is_null() || text.is_empty() {
        return parent;
    }
    let mut ss = ManuallyDrop::new(SharedString::from_str(text));
    let f: unsafe extern "C" fn(*mut u8, *mut u8) -> *mut u8 = std::mem::transmute(addr);
    let ret = f(parent, ss.raw.as_mut_ptr());
    if !ret.is_null() { ret } else { parent }
}

/// Encodes a GPUI `Length::Definite(DefiniteLength::Absolute(AbsoluteLength::Pixels(px)))`
/// (`tag = 0` in low 32 bits, `px.to_bits()` in high 32 bits).
#[inline]
fn px_length_u64(px: f32) -> u64 {
    (px.to_bits() as u64) << 32
}

/// Encodes a GPUI `Length::Definite(DefiniteLength::Fraction(frac))`
/// (`tag = 1` in low 32 bits, `frac.to_bits()` in high 32 bits).
#[inline]
fn rel_length_u64(frac: f32) -> u64 {
    ((frac.to_bits() as u64) << 32) | 1
}

/// Applies `flex() + flex_row() + flex_wrap() + w_full()` directly on `BoxedDiv`'s
/// `StyleRefinement` using the auto-extracted `style_shift` (`BOXED_PAD_TOP_OFF - 0x198`).
unsafe fn boxed_set_flex_row_wrap(node: *mut u8) -> *mut u8 {
    let sm_addr = FN_BOXED_STYLE_MUT.load(Ordering::Acquire);
    let top_off = BOXED_PAD_TOP_OFF.load(Ordering::Acquire) as usize;
    if sm_addr == 0 || top_off < 0x198 || node.is_null() {
        return node;
    }
    let s = top_off - 0x198;
    let mut slot = node;
    let f: unsafe extern "C" fn(*mut *mut u8) -> *mut u8 = std::mem::transmute(sm_addr);
    let st = f(&mut slot);
    if !st.is_null() {
        ptr::write_unaligned(st.add(0x1e8 + s) as *mut u64, rel_length_u64(1.0));
        *st.add(0x277 + s) = 1; // Display::Flex
        *st.add(0x278 + s) = 0; // FlexDirection::Row
        *st.add(0x27d + s) = 1; // FlexWrap::Wrap
    }
    slot
}

/// Applies per-edge padding (`top`, `right`, `bottom`, `left`) directly on `BoxedDiv`'s
/// `NodeStyle` using the auto-extracted `padding.top` offset (`+0x198` Stable / `+0x1b0` Canary).
unsafe fn boxed_set_padding(node: *mut u8, top: f32, right: f32, bottom: f32, left: f32) -> *mut u8 {
    let sm_addr = FN_BOXED_STYLE_MUT.load(Ordering::Acquire);
    let top_off = BOXED_PAD_TOP_OFF.load(Ordering::Acquire) as usize;
    if sm_addr == 0 || top_off == 0 || node.is_null() {
        return node;
    }
    // `BoxedDiv::style_mut(slot: *mut *mut BoxedDiv) -> *mut NodeStyle` (matches `0x8278ce4` / `0x81d8304`)
    let mut slot = node;
    let f: unsafe extern "C" fn(*mut *mut u8) -> *mut u8 = std::mem::transmute(sm_addr);
    let st = f(&mut slot);
    if !st.is_null() {
        if top > 0.0 {
            ptr::write_unaligned(st.add(top_off) as *mut u64, px_length_u64(top));
        }
        if right > 0.0 {
            ptr::write_unaligned(st.add(top_off + 0x08) as *mut u64, px_length_u64(right));
        }
        if bottom > 0.0 {
            ptr::write_unaligned(st.add(top_off + 0x10) as *mut u64, px_length_u64(bottom));
        }
        if left > 0.0 {
            ptr::write_unaligned(st.add(top_off + 0x18) as *mut u64, px_length_u64(left));
        }
    }
    slot
}

/// Creates a single client-only colored text span (`BoxedDiv`) with real `font_size` (+0x38)
/// and `line_height` (+0x58) — zero vertical overlap!
unsafe fn make_text_span(text: &str, rgba: u32, font_px: f32, line_h: f32) -> *mut u8 {
    let mut n = boxed_new();
    if n.is_null() {
        return ptr::null_mut();
    }
    n = boxed_call_hsla(&FN_BOXED_TEXT_COLOR, n, rgba);
    n = boxed_call_f32(&FN_BOXED_FONT_SIZE, n, font_px);
    n = boxed_call_f32(&FN_BOXED_LINE_HEIGHT, n, line_h);
    boxed_push_text(n, text)
}

/// Builds a single horizontal client-only diff row (`flex` + `flex_wrap`) displaying
/// Illegalcord-style colored diff spans (`#8A919B` gray, `#F47068` removed red, `#85E89D` added green)
/// followed cleanly on the SAME line by `(HH:MM edited)`.
unsafe fn make_diff_row(parts: &[DiffPart], ts_unix: u64, label_suffix: &str) -> *mut u8 {
    let mut row = boxed_new();
    if row.is_null() {
        return ptr::null_mut();
    }
    row = boxed_set_flex_row_wrap(row);

    for p in parts {
        if p.text.is_empty() {
            continue;
        }
        let color = match p.kind {
            DiffKind::Unchanged => EDITED_OLD_COLOR_RGBA,
            DiffKind::Removed => DIFF_REMOVED_RGBA,
            DiffKind::Added => DIFF_ADDED_RGBA,
        };
        let span = make_text_span(&p.text, color, 13.0, 18.0);
        if !span.is_null() {
            row = boxed_push_child(row, span);
        }
    }

    let hhmm = format_hhmm(ts_unix);
    let suffix = if !hhmm.is_empty() {
        format!("  ({hhmm}{label_suffix})")
    } else if !label_suffix.is_empty() {
        format!("  ({})", label_suffix.trim())
    } else {
        String::new()
    };
    if !suffix.is_empty() {
        let ts_span = make_text_span(&suffix, TIMESTAMP_COLOR_RGBA, 11.5, 18.0);
        if !ts_span.is_null() {
            row = boxed_push_child(row, ts_span);
        }
    }
    row
}

/// Builds the 100% client-only edit history stack (indented at `pl=72px` directly beneath the message).
unsafe fn build_edit_history_node(msg: &CachedMsg, cfg: &LeetcordConfig) -> *mut u8 {
    let mut col = boxed_new();
    if col.is_null() {
        return ptr::null_mut();
    }
    col = boxed_call_1(&FN_BOXED_FLEX, col);
    col = boxed_call_1(&FN_BOXED_FLEX_COL, col);
    col = boxed_call_1(&FN_BOXED_W_FULL, col);
    col = boxed_call_f32(&FN_BOXED_GAP, col, 2.0);

    if cfg.msglog_show_edit_diffs && cfg.msglog_separated_diffs {
        // Separated Diffs (Illegalcord `showEditDiffs && separatedDiffs`):
        // Show EVERY previous edit version in chronological order with #F47068 coral-red
        // removals relative to the next edit + unchanged #8A919B gray
        // (no redundant duplicate of the final message, since the real message is right above!).
        for (idx, ver) in msg.edit_history.iter().enumerate() {
            let next_content = if idx + 1 == msg.edit_history.len() {
                msg.latest_raw.as_str()
            } else {
                msg.edit_history[idx + 1].content.as_str()
            };
            let diff = create_message_diff(&ver.content, next_content);
            let orig_segs = build_view_segments(&diff, true);
            let orig_row = make_diff_row(&orig_segs, ver.timestamp_unix, " edited");
            if !orig_row.is_null() {
                col = boxed_push_child(col, orig_row);
            }
        }
    } else if cfg.msglog_show_edit_diffs {
        // Unified Inline Diffs (Illegalcord `showEditDiffs && !separatedDiffs`):
        // Each edit step shows unchanged (#8A919B) + removed (#F47068) + added (#85E89D).
        for (idx, ver) in msg.edit_history.iter().enumerate() {
            let next_content = if idx + 1 == msg.edit_history.len() {
                msg.latest_raw.as_str()
            } else {
                msg.edit_history[idx + 1].content.as_str()
            };
            let diff = create_message_diff(&ver.content, next_content);
            let row = make_diff_row(&diff, ver.timestamp_unix, " edited");
            if !row.is_null() {
                col = boxed_push_child(col, row);
            }
        }
    } else {
        // Classic muted gray previous versions (with local HH:MM timestamps)
        for ver in &msg.edit_history {
            let hhmm = format_hhmm(ver.timestamp_unix);
            let line = if hhmm.is_empty() {
                format!("{}  (edited)", ver.content)
            } else {
                format!("{}  ({hhmm} edited)", ver.content)
            };
            let span = make_text_span(&line, EDITED_OLD_COLOR_RGBA, 13.0, 18.0);
            if !span.is_null() {
                col = boxed_push_child(col, span);
            }
        }
    }

    col
}

// ============================================================================
// ISO-8601 Timestamp Parser (zero external crates)
// ============================================================================

pub fn parse_iso8601_unix(s: &str) -> u64 {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' {
        return 0;
    }
    let parse_u = |lo: usize, hi: usize| -> Option<i64> {
        std::str::from_utf8(&b[lo..hi]).ok()?.parse::<i64>().ok()
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(min), Some(sec)) = (
        parse_u(0, 4),
        parse_u(5, 7),
        parse_u(8, 10),
        parse_u(11, 13),
        parse_u(14, 16),
        parse_u(17, 19),
    ) else {
        return 0;
    };
    if !(1970..=2100).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return 0;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    if days < 0 {
        return 0;
    }
    (days as u64) * 86_400 + (hour as u64) * 3600 + (min as u64) * 60 + (sec as u64)
}

// ============================================================================
// Minimal Depth-Aware JSON Helpers (zero external crates)
// ============================================================================

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

fn parse_json_str(b: &[u8], start: usize) -> Option<(String, usize)> {
    if start >= b.len() || b[start] != b'"' {
        return None;
    }
    let mut i = start + 1;
    let mut out = String::new();
    while i < b.len() {
        let c = b[i];
        if c == b'"' {
            return Some((out, i + 1));
        }
        if c == b'\\' {
            i += 1;
            if i >= b.len() {
                return None;
            }
            match b[i] {
                b'"' => { out.push('"'); i += 1; }
                b'\\' => { out.push('\\'); i += 1; }
                b'/' => { out.push('/'); i += 1; }
                b'b' => { out.push('\u{0008}'); i += 1; }
                b'f' => { out.push('\u{000C}'); i += 1; }
                b'n' => { out.push('\n'); i += 1; }
                b'r' => { out.push('\r'); i += 1; }
                b't' => { out.push('\t'); i += 1; }
                b'u' => {
                    if i + 4 >= b.len() {
                        return None;
                    }
                    let hex = std::str::from_utf8(&b[i + 1..i + 5]).ok()?;
                    let code = u16::from_str_radix(hex, 16).ok()?;
                    i += 5;
                    if (0xD800..=0xDBFF).contains(&code)
                        && i + 5 < b.len()
                        && b[i] == b'\\'
                        && b[i + 1] == b'u'
                    {
                        if let Ok(low_hex) = std::str::from_utf8(&b[i + 2..i + 6]) {
                            if let Ok(low) = u16::from_str_radix(low_hex, 16) {
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let cp = 0x10000
                                        + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                    if let Some(ch) = char::from_u32(cp) {
                                        out.push(ch);
                                    }
                                    i += 6;
                                    continue;
                                }
                            }
                        }
                    }
                    if let Some(ch) = char::from_u32(code as u32) {
                        out.push(ch);
                    }
                }
                other => {
                    out.push(other as char);
                    i += 1;
                }
            }
        } else {
            let start_raw = i;
            while i < b.len() && b[i] != b'"' && b[i] != b'\\' {
                i += 1;
            }
            if let Ok(seg) = std::str::from_utf8(&b[start_raw..i]) {
                out.push_str(seg);
            } else {
                out.push_str(&String::from_utf8_lossy(&b[start_raw..i]));
            }
        }
    }
    None
}

fn skip_json_value(b: &[u8], mut i: usize) -> usize {
    i = skip_ws(b, i);
    if i >= b.len() {
        return i;
    }
    match b[i] {
        b'"' => {
            i += 1;
            while i < b.len() {
                if b[i] == b'\\' {
                    i += 2;
                } else if b[i] == b'"' {
                    return i + 1;
                } else {
                    i += 1;
                }
            }
            b.len()
        }
        b'{' | b'[' => {
            let mut depth = 0i32;
            let mut in_str = false;
            while i < b.len() {
                let c = b[i];
                if in_str {
                    if c == b'\\' {
                        i += 2;
                        continue;
                    } else if c == b'"' {
                        in_str = false;
                    }
                } else {
                    match c {
                        b'"' => in_str = true,
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth -= 1;
                            if depth == 0 {
                                return i + 1;
                            }
                        }
                        _ => {}
                    }
                }
                i += 1;
            }
            b.len()
        }
        _ => {
            while i < b.len() && !matches!(b[i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                i += 1;
            }
            i
        }
    }
}

fn json_field_str_span(json: &str, field: &str) -> Option<(String, usize, usize)> {
    let b = json.as_bytes();
    let mut i = skip_ws(b, 0);
    if i >= b.len() || b[i] != b'{' {
        return None;
    }
    i += 1;
    loop {
        i = skip_ws(b, i);
        if i >= b.len() || b[i] == b'}' {
            return None;
        }
        let (key, next_i) = parse_json_str(b, i)?;
        i = skip_ws(b, next_i);
        if i >= b.len() || b[i] != b':' {
            return None;
        }
        i = skip_ws(b, i + 1);
        if key == field {
            if i < b.len() && b[i] == b'"' {
                let (val, end_i) = parse_json_str(b, i)?;
                return Some((val, i, end_i));
            }
            return None;
        }
        i = skip_json_value(b, i);
        i = skip_ws(b, i);
        if i < b.len() && b[i] == b',' {
            i += 1;
        }
    }
}

fn json_field_str(json: &str, field: &str) -> Option<String> {
    json_field_str_span(json, field).map(|(v, _, _)| v)
}

fn json_field_scalar_str(json: &str, field: &str) -> Option<String> {
    let b = json.as_bytes();
    let mut i = skip_ws(b, 0);
    if i >= b.len() || b[i] != b'{' {
        return None;
    }
    i += 1;
    loop {
        i = skip_ws(b, i);
        if i >= b.len() || b[i] == b'}' {
            return None;
        }
        let (key, next_i) = parse_json_str(b, i)?;
        i = skip_ws(b, next_i);
        if i >= b.len() || b[i] != b':' {
            return None;
        }
        i = skip_ws(b, i + 1);
        let val_end = skip_json_value(b, i);
        if key == field {
            if i < b.len() && b[i] == b'"' {
                return parse_json_str(b, i).map(|(v, _)| v);
            }
            let raw = json.get(i..val_end)?.trim();
            if raw == "null" || raw.is_empty() {
                return None;
            }
            return Some(raw.to_string());
        }
        i = skip_ws(b, val_end);
        if i < b.len() && b[i] == b',' {
            i += 1;
        }
    }
}

fn json_field_bool(json: &str, field: &str) -> Option<bool> {
    let s = json_field_scalar_str(json, field)?;
    match s.as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn json_field_u64(json: &str, field: &str) -> Option<u64> {
    json_field_scalar_str(json, field)?.parse::<u64>().ok()
}

fn json_field_obj_slice<'a>(json: &'a str, field: &str) -> Option<&'a str> {
    let b = json.as_bytes();
    let mut i = skip_ws(b, 0);
    if i >= b.len() || b[i] != b'{' {
        return None;
    }
    i += 1;
    loop {
        i = skip_ws(b, i);
        if i >= b.len() || b[i] == b'}' {
            return None;
        }
        let (key, next_i) = parse_json_str(b, i)?;
        i = skip_ws(b, next_i);
        if i >= b.len() || b[i] != b':' {
            return None;
        }
        i = skip_ws(b, i + 1);
        let val_end = skip_json_value(b, i);
        if key == field {
            if i < b.len() && b[i] == b'{' {
                return json.get(i..val_end);
            }
            return None;
        }
        i = skip_ws(b, val_end);
        if i < b.len() && b[i] == b',' {
            i += 1;
        }
    }
}

fn json_field_attachments(json: &str) -> Option<Vec<LoggedAttachment>> {
    let b = json.as_bytes();
    let mut i = skip_ws(b, 0);
    if i >= b.len() || b[i] != b'{' {
        return None;
    }
    i += 1;
    loop {
        i = skip_ws(b, i);
        if i >= b.len() || b[i] == b'}' {
            return None;
        }
        let (key, next_i) = parse_json_str(b, i)?;
        i = skip_ws(b, next_i);
        if i >= b.len() || b[i] != b':' {
            return None;
        }
        i = skip_ws(b, i + 1);
        if key == "attachments" {
            if i >= b.len() || b[i] != b'[' {
                return None;
            }
            let mut out = Vec::new();
            i += 1;
            loop {
                i = skip_ws(b, i);
                if i >= b.len() || b[i] == b']' {
                    return Some(out);
                }
                let item_end = skip_json_value(b, i);
                if b[i] == b'{' {
                    if let Some(obj) = json.get(i..item_end) {
                        if let Some(id) = json_field_str(obj, "id") {
                            let filename = json_field_str(obj, "filename")
                                .unwrap_or_else(|| format!("attachment_{id}"));
                            let url = json_field_str(obj, "url").unwrap_or_default();
                            out.push(LoggedAttachment {
                                id,
                                filename,
                                url,
                                deleted: false,
                            });
                        }
                    }
                }
                i = skip_ws(b, item_end);
                if i < b.len() && b[i] == b',' {
                    i += 1;
                }
            }
        }
        i = skip_json_value(b, i);
        i = skip_ws(b, i);
        if i < b.len() && b[i] == b',' {
            i += 1;
        }
    }
}

fn json_field_str_array(json: &str, field: &str) -> Vec<String> {
    let b = json.as_bytes();
    let mut i = skip_ws(b, 0);
    if i >= b.len() || b[i] != b'{' {
        return Vec::new();
    }
    i += 1;
    loop {
        i = skip_ws(b, i);
        if i >= b.len() || b[i] == b'}' {
            return Vec::new();
        }
        let Some((key, next_i)) = parse_json_str(b, i) else {
            return Vec::new();
        };
        i = skip_ws(b, next_i);
        if i >= b.len() || b[i] != b':' {
            return Vec::new();
        }
        i = skip_ws(b, i + 1);
        if key == field && i < b.len() && b[i] == b'[' {
            let mut out = Vec::new();
            i += 1;
            loop {
                i = skip_ws(b, i);
                if i >= b.len() || b[i] == b']' {
                    return out;
                }
                if let Some((s, end_i)) = parse_json_str(b, i) {
                    out.push(s);
                    i = skip_ws(b, end_i);
                } else {
                    i = skip_json_value(b, i);
                    i = skip_ws(b, i);
                }
                if i < b.len() && b[i] == b',' {
                    i += 1;
                }
            }
        }
        i = skip_json_value(b, i);
        i = skip_ws(b, i);
        if i < b.len() && b[i] == b',' {
            i += 1;
        }
    }
}

fn neutralize_json_nonce(json: &str) -> Option<String> {
    let b = json.as_bytes();
    let mut i = skip_ws(b, 0);
    if i >= b.len() || b[i] != b'{' {
        return None;
    }
    i += 1;
    loop {
        i = skip_ws(b, i);
        if i >= b.len() || b[i] == b'}' {
            return None;
        }
        let (key, next_i) = parse_json_str(b, i)?;
        i = skip_ws(b, next_i);
        if i >= b.len() || b[i] != b':' {
            return None;
        }
        i = skip_ws(b, i + 1);
        let val_end = skip_json_value(b, i);
        if key == "nonce" {
            let mut out = String::with_capacity(json.len() + 8);
            out.push_str(&json[..i]);
            out.push_str("null");
            out.push_str(&json[val_end..]);
            return Some(out);
        }
        i = skip_ws(b, val_end);
        if i < b.len() && b[i] == b',' {
            i += 1;
        }
    }
}

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

fn extract_author_info(json: &str) -> (Option<String>, Option<String>, bool) {
    let Some(author_obj) = json_field_obj_slice(json, "author") else {
        return (None, None, false);
    };
    let name = json_field_str(author_obj, "username")
        .or_else(|| json_field_str(author_obj, "global_name"));
    let id = json_field_str(author_obj, "id");
    let is_bot = json_field_bool(author_obj, "bot").unwrap_or(false);
    (name, id, is_bot)
}

// ============================================================================
// Detours (ZERO `message.content` mutation — 100% Client-Only!)
// ============================================================================

unsafe fn event_json_str<'a>(event: *const DispatchEvent) -> Option<&'a str> {
    if event.is_null() {
        return None;
    }
    let ev = &*event;
    if ev.json_ptr.is_null() || ev.json_len == 0 || ev.json_len > 16 * 1024 * 1024 {
        return None;
    }
    std::str::from_utf8(std::slice::from_raw_parts(ev.json_ptr, ev.json_len)).ok()
}

unsafe extern "C" fn detour_ready(
    out: *mut u8,
    state: *mut u8,
    event: *const DispatchEvent,
    change_set: *mut u8,
) -> *mut u8 {
    if let Some(json) = event_json_str(event) {
        if let Some(user_obj) = json_field_obj_slice(json, "user") {
            if let Some(uid) = json_field_str(user_obj, "id") {
                set_self_user_id(uid);
            }
        }
        crate::plugins::silent_call::ingest_ready_private_channels(json);
    }
    let orig: FnDispatchHandler = std::mem::transmute(ORIG_READY.load(Ordering::Acquire));
    orig(out, state, event, change_set)
}

unsafe extern "C" fn detour_message_create(
    out: *mut u8,
    state: *mut u8,
    event: *const DispatchEvent,
    change_set: *mut u8,
) -> *mut u8 {
    let orig: FnDispatchHandler =
        std::mem::transmute(ORIG_MSG_CREATE.load(Ordering::Acquire));

    if IN_SYNTHETIC_EVENT.with(|f| f.get()) {
        return orig(out, state, event, change_set);
    }

    maybe_replay_persisted_logs(state, change_set);

    let cfg = config::get();
    let mut sanitized_json: Option<String> = None;

    if let Some(json) = event_json_str(event) {
        if let (Some(id), Some(channel_id)) = (
            json_field_str(json, "id"),
            json_field_str(json, "channel_id"),
        ) {
            let content = json_field_str(json, "content").unwrap_or_default();
            let guild_id = json_field_str(json, "guild_id");
            let (author, author_id, is_bot) = extract_author_info(json);
            let flags = json_field_u64(json, "flags").unwrap_or(0);
            let is_ephemeral = (flags & MSG_FLAG_EPHEMERAL) != 0;
            let nonce = json_field_scalar_str(json, "nonce");
            let attachments = json_field_attachments(json).unwrap_or_default();

            let mut spoofed_nonce = false;
            if let Ok(mut c) = cache().lock() {
                if cfg.msglog_enabled && !crate::is_critical_update_locked() {
                    if let Some(ref nc) = nonce {
                        if c.is_spoofed_nonce(
                            &channel_id,
                            &id,
                            nc,
                            author_id.as_deref().unwrap_or(""),
                        ) {
                            spoofed_nonce = true;
                        }
                    }
                }
                c.insert_created(
                    channel_id.clone(),
                    id.clone(),
                    guild_id,
                    author,
                    author_id,
                    is_bot,
                    is_ephemeral,
                    if spoofed_nonce { None } else { nonce },
                    content,
                    attachments,
                    json.to_string(),
                );
            }

            if spoofed_nonce {
                if let Some(patched) = neutralize_json_nonce(json) {
                    NONCE_BLOCKED_COUNT.fetch_add(1, Ordering::Relaxed);
                    crate::log_line(&format!(
                        "[msglog] Blocked spoofed nonce replacement on ch={channel_id} msg={id}"
                    ));
                    sanitized_json = Some(patched);
                }
            }
        }
    }

    if let Some(ref patched) = sanitized_json {
        let ev = &*event;
        let mod_event = DispatchEvent {
            name_ptr: ev.name_ptr,
            name_len: ev.name_len,
            json_ptr: patched.as_ptr(),
            json_len: patched.len(),
        };
        return orig(out, state, &mod_event, change_set);
    }

    orig(out, state, event, change_set)
}

/// Pure observer: records previous versions & deleted attachments into our client-only cache,
/// and ALWAYS forwards the 100% unmodified `MESSAGE_UPDATE` event to Discord!
unsafe extern "C" fn detour_message_update(
    out: *mut u8,
    state: *mut u8,
    event: *const DispatchEvent,
    change_set: *mut u8,
) -> *mut u8 {
    let orig: FnDispatchHandler =
        std::mem::transmute(ORIG_MSG_UPDATE.load(Ordering::Acquire));

    if IN_SYNTHETIC_EVENT.with(|f| f.get()) {
        return orig(out, state, event, change_set);
    }

    maybe_replay_persisted_logs(state, change_set);

    let cfg = config::get();
    if cfg.msglog_enabled && !crate::is_critical_update_locked() {
        if let Some(json) = event_json_str(event) {
            if let (Some(id), Some(channel_id)) = (
                json_field_str(json, "id"),
                json_field_str(json, "channel_id"),
            ) {
                let new_content = json_field_str(json, "content");
                let new_attachments = json_field_attachments(json);
                if new_content.is_some() || new_attachments.is_some() {
                    let guild_id = json_field_str(json, "guild_id");
                    let (author, author_id, is_bot) = extract_author_info(json);
                    let flags = json_field_u64(json, "flags").unwrap_or(0);
                    let is_ephemeral = (flags & MSG_FLAG_EPHEMERAL) != 0;
                    let edit_ts_unix = json_field_str(json, "edited_timestamp")
                        .map(|s| parse_iso8601_unix(&s))
                        .unwrap_or(0);

                    let (is_new_edit, del_att_n, prev_raw) = if let Ok(mut c) = cache().lock() {
                        c.record_update(
                            channel_id.clone(),
                            id.clone(),
                            guild_id,
                            author,
                            author_id,
                            is_bot,
                            is_ephemeral,
                            new_content.clone(),
                            new_attachments,
                            edit_ts_unix,
                            &cfg,
                        )
                    } else {
                        (false, 0, String::new())
                    };

                    if is_new_edit || del_att_n > 0 {
                        if is_new_edit {
                            EDITED_COUNT.fetch_add(1, Ordering::Relaxed);
                        }
                        if del_att_n > 0 {
                            DELETED_ATT_COUNT.fetch_add(del_att_n as u64, Ordering::Relaxed);
                        }
                        save_store_to_disk();
                        crate::log_line(&format!(
                            "[msglog] EDITED (client-only, del_att={del_att_n}) ch={channel_id} msg={id} | old={prev_raw:?} -> new={:?}",
                            new_content.as_deref().unwrap_or("")
                        ));
                    }
                }
            }
        }
    }

    // ALWAYS forward the 100% untouched original Gateway event to libdiscord!
    orig(out, state, event, change_set)
}

unsafe extern "C" fn detour_message_delete(
    out: *mut u8,
    state: *mut u8,
    event: *const DispatchEvent,
    change_set: *mut u8,
) -> *mut u8 {
    let orig_del: FnDispatchHandler =
        std::mem::transmute(ORIG_MSG_DELETE.load(Ordering::Acquire));

    let cfg = config::get();
    if !cfg.msglog_enabled || !cfg.msglog_log_deletes || crate::is_critical_update_locked() {
        return orig_del(out, state, event, change_set);
    }

    let Some(json) = event_json_str(event) else {
        return orig_del(out, state, event, change_set);
    };

    let Some(channel_id) = json_field_str(json, "channel_id") else {
        return orig_del(out, state, event, change_set);
    };
    let guild_id = json_field_str(json, "guild_id");

    let mut ids = json_field_str_array(json, "ids");
    let is_bulk = !ids.is_empty();
    if ids.is_empty() {
        if let Some(single_id) = json_field_str(json, "id") {
            ids.push(single_id);
        }
    }
    if ids.is_empty() {
        return orig_del(out, state, event, change_set);
    }

    let orig_update_addr = ORIG_MSG_UPDATE.load(Ordering::Acquire);
    let update_name = b"MESSAGE_UPDATE";
    let delete_name = b"MESSAGE_DELETE";
    let mut persisted_dirty = false;
    let mut passthrough_ids: Vec<String> = Vec::new();

    for msg_id in &ids {
        let pre_cached = cache()
            .lock()
            .ok()
            .and_then(|c| c.get_cloned(&channel_id, msg_id));

        let ignored = match pre_cached {
            Some(ref cm) => should_ignore_msg(cm, false, &cfg),
            None => should_ignore_uncached_delete(&channel_id, guild_id.as_deref(), &cfg),
        };
        if ignored {
            passthrough_ids.push(msg_id.clone());
            continue;
        }

        let marked = cache().lock().ok().map(|mut c| {
            c.mark_deleted(
                &channel_id,
                msg_id,
                guild_id.as_deref(),
                cfg.msglog_log_deleted_attachments,
            )
        });

        let Some((cm, already_deleted, del_att_n)) = marked else {
            continue;
        };
        if already_deleted {
            continue;
        }
        if cm.is_persistable() {
            persisted_dirty = true;
            DELETED_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        if del_att_n > 0 {
            DELETED_ATT_COUNT.fetch_add(del_att_n as u64, Ordering::Relaxed);
        }

        // Dispatch a 100% CONTENT-FREE `MESSAGE_UPDATE` (`{"id":...,"channel_id":...}`) to
        // mark the message dirty in `change_set` so GPUI immediately re-renders the row
        // WITHOUT modifying `message.content` or any field of the message!
        let mut refresh_ok = false;
        if orig_update_addr != 0 {
            let guild_part = guild_id
                .as_deref()
                .map(|g| format!(",\"guild_id\":\"{}\"", escape_json_str(g)))
                .unwrap_or_default();
            let ping_json = format!(
                "{{\"id\":\"{}\",\"channel_id\":\"{}\"{}}}",
                escape_json_str(msg_id),
                escape_json_str(&channel_id),
                guild_part,
            );
            let orig_update: FnDispatchHandler = std::mem::transmute(orig_update_addr);
            let ping_ev = DispatchEvent {
                name_ptr: update_name.as_ptr(),
                name_len: update_name.len(),
                json_ptr: ping_json.as_ptr(),
                json_len: ping_json.len(),
            };
            let mut ping_out = [0u8; 160];
            IN_SYNTHETIC_EVENT.with(|f| f.set(true));
            let _ = orig_update(ping_out.as_mut_ptr(), state, &ping_ev, change_set);
            IN_SYNTHETIC_EVENT.with(|f| f.set(false));
            refresh_ok = *(ping_out.as_ptr() as *const i64) == -2;
        }

        let who = if cm.author.is_empty() { "scrollback" } else { &cm.author };
        crate::log_line(&format!(
            "[msglog] DELETED (client-only, refresh={refresh_ok}, del_att={del_att_n}) ch={channel_id} msg={msg_id} author={who:?} | content={:?}",
            cm.latest_raw
        ));
    }

    if persisted_dirty {
        save_store_to_disk();
    }

    // Forward ignored deletes cleanly to Discord's real MESSAGE_DELETE handler
    if !passthrough_ids.is_empty() {
        if !is_bulk && passthrough_ids.len() == ids.len() {
            return orig_del(out, state, event, change_set);
        }
        let guild_part = guild_id
            .as_deref()
            .map(|g| format!(",\"guild_id\":\"{}\"", escape_json_str(g)))
            .unwrap_or_default();
        for pid in &passthrough_ids {
            let del_json = format!(
                "{{\"id\":\"{}\",\"channel_id\":\"{}\"{}}}",
                escape_json_str(pid),
                escape_json_str(&channel_id),
                guild_part
            );
            let ev = DispatchEvent {
                name_ptr: delete_name.as_ptr(),
                name_len: delete_name.len(),
                json_ptr: del_json.as_ptr(),
                json_len: del_json.len(),
            };
            let mut tmp_out = [0u8; 160];
            let _ = orig_del(tmp_out.as_mut_ptr(), state, &ev, change_set);
        }
    }

    if !out.is_null() {
        *(out as *mut i64) = -2;
    }
    out
}

/// 100% Client-Only GPUI chat message row detour (`render_message_row`).
/// Wraps Discord's unmodified rendered message node with native GPUI edit history,
/// per-word `#F47068`/`#85E89D` diffs, Red Text / Red Overlay / Collapse Deleted visuals,
/// and `[deleted]` / `[deleted attachment]` badges — NEVER touching `message.content`!
unsafe extern "C" fn detour_render_message_row(
    msg: *const u8,
    a2: *const u8,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
    a7: usize,
    a8: usize,
) -> *mut u8 {
    let orig: FnRenderMessageRow =
        std::mem::transmute(ORIG_RENDER_MSG_ROW.load(Ordering::Acquire));

    if msg.is_null() || (msg as usize) < 0x10000 {
        return orig(msg, a2, a3, a4, a5, a6, a7, a8);
    }

    let cfg = config::get();
    if !cfg.msglog_enabled || crate::is_critical_update_locked() {
        return orig(msg, a2, a3, a4, a5, a6, a7, a8);
    }

    let msg_id_u64 = ptr::read_unaligned(msg.add(MSG_ID_OFFSET) as *const u64);
    if msg_id_u64 == 0 {
        return orig(msg, a2, a3, a4, a5, a6, a7, a8);
    }

    let notable = cache()
        .lock()
        .ok()
        .and_then(|c| c.lookup_notable_by_u64(msg_id_u64));

    let Some(entry) = notable else {
        return orig(msg, a2, a3, a4, a5, a6, a7, a8);
    };

    let show_deleted = entry.deleted && cfg.msglog_log_deletes;
    let show_edits = cfg.msglog_log_edits && cfg.msglog_inline_edits && !entry.edit_history.is_empty();
    let show_del_atts = cfg.msglog_log_deleted_attachments && !entry.deleted_attachments.is_empty();

    if !show_deleted && !show_edits && !show_del_atts {
        return orig(msg, a2, a3, a4, a5, a6, a7, a8);
    }

    let can_build_ui = CLIENT_UI_ACTIVE.load(Ordering::Relaxed);

    // Collapsed deleted mode: render a compact client-only indented collapsed banner
    if show_deleted && cfg.msglog_collapse_deleted && can_build_ui {
        let mut box_node = boxed_new();
        if !box_node.is_null() {
            box_node = boxed_call_1(&FN_BOXED_FLEX, box_node);
            box_node = boxed_call_1(&FN_BOXED_FLEX_COL, box_node);
            box_node = boxed_call_1(&FN_BOXED_W_FULL, box_node);
            box_node = boxed_call_hsla(&FN_BOXED_BG, box_node, DELETED_OVERLAY_BG_RGBA);
            box_node = boxed_call_f32(&FN_BOXED_ROUNDED, box_node, 4.0);
            box_node = boxed_set_padding(box_node, 4.0, 16.0, 4.0, 72.0);
            let who = if entry.author.is_empty() {
                "deleted message"
            } else {
                entry.author.as_str()
            };
            let lbl = format!("[deleted message from {who} — open Settings > Leetcord > History Viewer]");
            let span = make_text_span(&lbl, DELETED_COLOR_RGBA, 12.5, 18.0);
            if !span.is_null() {
                box_node = boxed_push_child(box_node, span);
            }
            return box_node;
        }
    }

    // Apply native Danger Red color to foreground TextRuns during `orig(...)` if deleted in Red Text mode
    let paint_red_text = show_deleted && cfg.msglog_delete_style == DeleteStyle::Text;
    let orig_node = if paint_red_text {
        let prev = RENDER_COLOR_OVERRIDE.with(|c| {
            let p = c.get();
            c.set(DELETED_COLOR_RGBA);
            p
        });
        let n = orig(msg, a2, a3, a4, a5, a6, a7, a8);
        RENDER_COLOR_OVERRIDE.with(|c| c.set(prev));
        n
    } else {
        orig(msg, a2, a3, a4, a5, a6, a7, a8)
    };

    if orig_node.is_null() || !can_build_ui {
        return orig_node;
    }

    // Wrap `orig_node` inside a 100% client-only `flex_col` BoxedDiv
    let mut wrapper = boxed_new();
    if wrapper.is_null() {
        return orig_node;
    }
    wrapper = boxed_call_1(&FN_BOXED_FLEX, wrapper);
    wrapper = boxed_call_1(&FN_BOXED_FLEX_COL, wrapper);
    wrapper = boxed_call_1(&FN_BOXED_W_FULL, wrapper);

    // Red Overlay style (exact Illegalcord 15% red translucent highlight!)
    if show_deleted && cfg.msglog_delete_style == DeleteStyle::Overlay {
        wrapper = boxed_call_hsla(&FN_BOXED_BG, wrapper, DELETED_OVERLAY_BG_RGBA);
        wrapper = boxed_call_f32(&FN_BOXED_ROUNDED, wrapper, 4.0);
    }

    // 1. Real, 100% unmodified Discord message node (avatar + username + body)
    wrapper = boxed_push_child(wrapper, orig_node);

    // 2. Indented client-only metadata column (aligned at `pl=72px` directly under message text!)
    if show_edits || show_deleted || show_del_atts {
        let mut meta = boxed_new();
        if !meta.is_null() {
            meta = boxed_call_1(&FN_BOXED_FLEX, meta);
            meta = boxed_call_1(&FN_BOXED_FLEX_COL, meta);
            meta = boxed_call_1(&FN_BOXED_W_FULL, meta);
            meta = boxed_call_f32(&FN_BOXED_GAP, meta, 2.0);
            meta = boxed_set_padding(meta, 1.0, 16.0, 4.0, 72.0);

            if show_edits {
                let hist_node = build_edit_history_node(&entry, &cfg);
                if !hist_node.is_null() {
                    meta = boxed_push_child(meta, hist_node);
                }
            }

            if show_deleted {
                let hhmm = format_hhmm(entry.deleted_at_unix);
                let tag = if hhmm.is_empty() {
                    "[deleted]".to_string()
                } else {
                    format!("[deleted at {hhmm}]")
                };
                let badge = make_text_span(&tag, DELETED_COLOR_RGBA, 12.0, 16.0);
                if !badge.is_null() {
                    meta = boxed_push_child(meta, badge);
                }
            }

            if show_del_atts {
                let names: Vec<&str> = entry
                    .deleted_attachments
                    .iter()
                    .map(|a| a.filename.as_str())
                    .collect();
                let att_lbl = format!(
                    "[deleted attachment{}: {}]",
                    if names.len() > 1 { "s" } else { "" },
                    names.join(", ")
                );
                let badge = make_text_span(&att_lbl, DIFF_REMOVED_RGBA, 12.0, 16.0);
                if !badge.is_null() {
                    meta = boxed_push_child(meta, badge);
                }
            }

            wrapper = boxed_push_child(wrapper, meta);
        }
    }

    if !CLIENT_UI_LOGGED.swap(true, Ordering::Relaxed) {
        crate::log_line("[msglog] 100% client-only GPUI message wrapper active!");
    }
    wrapper
}

/// Detour on FOREGROUND `resolve_run_color` (returns `Hsla` directly at `out+0` on Beta 0.1,
/// Stable 2.0, AND Canary 2.0 — never touches `resolve_run_bg_color`!).
/// Active ONLY when `RENDER_COLOR_OVERRIDE != 0` during `detour_render_message_row` for a
/// deleted message in Red Text mode, turning ONLY the deleted message's foreground text `#F04747` red.
unsafe extern "C" fn detour_resolve_run_color(
    out: *mut u8,
    theme: *const u8,
    text_style: *const u8,
    run: *const u8,
    a5: usize,
) -> *mut u8 {
    let rgba = RENDER_COLOR_OVERRIDE.with(|c| c.get());
    if rgba != 0 && !out.is_null() {
        if !RED_RENDER_LOGGED.swap(true, Ordering::Relaxed) {
            crate::log_line("[msglog] Native #F04747 client-only foreground red text active!");
        }
        let hsla = gpui::rgba_to_hsla(rgba);
        ptr::write_unaligned(out as *mut [f32; 4], hsla);
        return out;
    }
    let orig: FnResolveRunColor =
        std::mem::transmute(ORIG_RESOLVE_RUN_COLOR.load(Ordering::Acquire));
    orig(out, theme, text_style, run, a5)
}

// ============================================================================
// Auto-Resolver (`.rdata` Dispatch Table + `READY` + Client-Only Chat UI + Color Hook)
// ============================================================================

#[derive(Clone, Copy, Debug, Default)]
pub struct ChatUiHooks {
    pub render_msg_row_rva: Option<u32>,
    pub new_boxed_div_rva: Option<u32>,
    pub style_mut_rva: Option<u32>,
    pub pad_top_off: u32,
    pub flex_rva: Option<u32>,
    pub flex_col_rva: Option<u32>,
    pub flex_wrap_rva: Option<u32>,
    pub w_full_rva: Option<u32>,
    pub text_color_rva: Option<u32>,
    pub bg_rva: Option<u32>,
    pub font_size_rva: Option<u32>,
    pub line_height_rva: Option<u32>,
    pub gap_rva: Option<u32>,
    pub rounded_rva: Option<u32>,
    pub push_child_rva: Option<u32>,
    pub push_text_rva: Option<u32>,
}

impl ChatUiHooks {
    pub fn core_ready(&self) -> bool {
        self.render_msg_row_rva.is_some()
            && self.new_boxed_div_rva.is_some()
            && self.flex_rva.is_some()
            && self.flex_col_rva.is_some()
            && self.push_child_rva.is_some()
            && self.push_text_rva.is_some()
            && self.text_color_rva.is_some()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedMsgLog {
    pub ready_rva: Option<u32>,
    pub msg_create_rva: Option<u32>,
    pub msg_delete_rva: Option<u32>,
    pub msg_update_rva: Option<u32>,
    pub resolve_run_color_rva: Option<u32>,
    pub chat_ui: ChatUiHooks,
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn resolve_dispatch_from_rdata(pe: &PeView) -> Option<(Option<u32>, u32, u32, u32)> {
    let rbytes = pe.rdata;
    let base = pe.image_base;
    let text_lo = base + pe.text_rva as u64;
    let text_hi = text_lo + pe.text.len() as u64;
    let rdata_lo = base + pe.rdata_rva as u64;
    let rdata_hi = rdata_lo + pe.rdata.len() as u64;

    let read_u64 = |off: usize| -> u64 {
        u64::from_le_bytes(rbytes[off..off + 8].try_into().unwrap())
    };
    let matches_str = |ptr: u64, len: u64, expected: &[u8]| -> bool {
        if len as usize != expected.len() || ptr < rdata_lo || ptr + len > rdata_hi {
            return false;
        }
        let off = (ptr - rdata_lo) as usize;
        &rbytes[off..off + expected.len()] == expected
    };
    let in_text = |ptr: u64| -> bool { ptr >= text_lo && ptr + 32 < text_hi };

    let mut off = 0usize;
    while off + 96 <= rbytes.len() {
        if read_u64(off + 8) == 14 {
            let p0 = read_u64(off);
            let f0 = read_u64(off + 16);
            if in_text(f0) && matches_str(p0, 14, b"MESSAGE_CREATE") {
                let p1 = read_u64(off + 24);
                let l1 = read_u64(off + 32);
                let f1 = read_u64(off + 40);
                let p2 = read_u64(off + 48);
                let l2 = read_u64(off + 56);
                let p3 = read_u64(off + 72);
                let l3 = read_u64(off + 80);
                let f3 = read_u64(off + 88);
                if in_text(f1)
                    && in_text(f3)
                    && matches_str(p1, l1, b"MESSAGE_DELETE")
                    && matches_str(p2, l2, b"MESSAGE_DELETE_BULK")
                    && matches_str(p3, l3, b"MESSAGE_UPDATE")
                {
                    let mut ready_rva = None;
                    let lo = off.saturating_sub(8192) & !7;
                    let hi = (off + 8192).min(rbytes.len().saturating_sub(24));
                    let mut ro = lo;
                    while ro <= hi {
                        if read_u64(ro + 8) == 5 {
                            let rp = read_u64(ro);
                            let rf = read_u64(ro + 16);
                            if in_text(rf) && matches_str(rp, 5, b"READY") {
                                ready_rva = Some((rf - base) as u32);
                                break;
                            }
                        }
                        ro += 8;
                    }
                    return Some((
                        ready_rva,
                        (f0 - base) as u32,
                        (f1 - base) as u32,
                        (f3 - base) as u32,
                    ));
                }
            }
        }
        off += 8;
    }
    None
}

/// Structurally resolves FOREGROUND `resolve_run_color` (returning `Hsla` directly at `out+0`):
/// - Beta 0.1 (`0x56173e2`): `cmp byte ptr [r9+0x56], 0; jz ...` (`41 80 79 56 00 74`)
/// - Phoenix 2.0 Stable (`0xf62113b`) & Canary (`0x10cd1632`): `cmp byte ptr [r15+0x56], 0; jz ...` (`41 80 7F 56 00 74`)
/// Disambiguated from `resolve_run_bg_color` (`Option<Hsla>`, which uses `48 8D 4E 04 E8`)
/// by requiring direct `Hsla` output `48 89 F1 E8` (`mov rcx, rsi; call rgba_to_hsla`) right after the test!
fn resolve_foreground_run_color(pe: &PeView) -> Option<u32> {
    let text = pe.text;
    let mut cands = Vec::new();
    let mut i = 0usize;
    while i + 24 <= text.len() {
        if text[i] == 0x41
            && text[i + 1] == 0x80
            && (text[i + 2] == 0x79 || text[i + 2] == 0x7F)
            && (0x54..=0x5B).contains(&text[i + 3])
            && text[i + 4] == 0x00
            && text[i + 5] == 0x74
        {
            // Verify direct `Hsla` output (`mov rcx, rsi; call rgba_to_hsla` = `48 89 F1 E8`),
            // explicitly excluding background `resolve_run_bg_color` (`lea rcx, [rsi+4]; call ...`).
            let post = &text[i + 6..(i + 24).min(text.len())];
            if find_subslice(post, &[0x48, 0x89, 0xF1, 0xE8]).is_some() {
                let hit_rva = pe.text_rva + i as u32;
                if let Some((fb, fe)) = pe.enclosing_function(hit_rva) {
                    let sz = fe - fb;
                    if (120..=800).contains(&sz) && (hit_rva - fb) < 0x40 {
                        cands.push(fb);
                    }
                }
            }
            i += 6;
        } else {
            i += 1;
        }
    }
    cands.dedup();
    if cands.len() == 1 {
        Some(cands[0])
    } else {
        None
    }
}

/// Structurally resolves `render_message_row` (`edited_big`) and all native client-only
/// `BoxedDiv` builder/styling/push helpers across Beta 0.1, Stable 2.0, and Canary 2.0.
fn resolve_chat_ui_hooks(pe: &PeView) -> ChatUiHooks {
    let mut ui = ChatUiHooks::default();

    // 1. Locate `new_boxed_div` via its unique 0-arg constructor AOB
    let nbd_hits = scan_aob(pe.text, PAT_NEW_BOXED_DIV);
    if nbd_hits.len() == 1 {
        ui.new_boxed_div_rva = Some(pe.text_rva + nbd_hits[0] as u32);
    }

    // 2. Locate `render_message_row` (`edited_big`) via RIP-relative LEA to `\x0fmessage-edited-`
    //    inside a large (>2000B) function that accesses `[msg + 0x1F8]`.
    let Some(str_off) = find_subslice(pe.rdata, b"message-edited-") else {
        return ui;
    };
    if str_off == 0 {
        return ui;
    }
    let target_rva = pe.rdata_rva + (str_off - 1) as u32;
    let text = pe.text;
    let trva = pe.text_rva;

    let mut big_bounds: Option<(u32, u32)> = None;
    let mut i = 0usize;
    let n = text.len().saturating_sub(7);
    while i < n {
        let b = text[i];
        if (b == 0x48 || b == 0x4C) && text[i + 1] == 0x8D && (text[i + 2] & 0xC7) == 5 {
            let disp = i32::from_le_bytes([text[i + 3], text[i + 4], text[i + 5], text[i + 6]]);
            let tgt = (trva + i as u32).wrapping_add(7).wrapping_add(disp as u32);
            if tgt == target_rva {
                let lea_rva = trva + i as u32;
                if let Some((fb, fe)) = pe.enclosing_function(lea_rva) {
                    if fe - fb > 2000 {
                        big_bounds = Some((fb, fe));
                        break;
                    }
                } else {
                    // Fallback if `.pdata` entry is split/missing (Beta 0.1): walk back to standard prologue
                    const PROL: [u8; 12] = [
                        0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53,
                    ];
                    const EPIL: [u8; 13] = [
                        0x5B, 0x5F, 0x5E, 0x41, 0x5C, 0x41, 0x5D, 0x41, 0x5E, 0x41, 0x5F, 0x5D,
                        0xC3,
                    ];
                    let lo = i.saturating_sub(16_384);
                    let mut k = i;
                    while k > lo {
                        k -= 1;
                        if text[k..k + 12] == PROL {
                            let end_hi = (k + 24_000).min(text.len());
                            if let Some(ep) = find_subslice(&text[k..end_hi], &EPIL) {
                                if ep > 2000 {
                                    big_bounds = Some((trva + k as u32, trva + (k + ep + 13) as u32));
                                    break;
                                }
                            }
                        }
                    }
                    if big_bounds.is_some() {
                        break;
                    }
                }
            }
            i += 7;
        } else {
            i += 1;
        }
    }

    let Some((fb, fe)) = big_bounds else {
        return ui;
    };
    ui.render_msg_row_rva = Some(fb);

    let Some(body) = pe.text_slice(fb, (fe - fb) as usize) else {
        return ui;
    };

    // 3. Discover `style_mut` & `push_child` from calls inside `render_message_row` (or its tail `wrap` helper)
    let mut style_mut_rva: Option<u32> = None;

    // 3a. Phoenix 2.0: find `wrap` helper (direct callee of `render_message_row`, 80..320B,
    //     whose last two calls are identical `push_child` and calls `new_boxed_div`, `flex`, `flex_col`, `w_full`).
    let mut wrap_cands: Vec<u32> = Vec::new();
    let ret_pos = body
        .windows(4)
        .rposition(|w| w == [0x41, 0x5F, 0x5D, 0xC3])
        .map(|p| p + 2)
        .or_else(|| body.windows(2).rposition(|w| w == [0x5D, 0xC3]));
    if let Some(ret_off) = ret_pos {
        if ret_off > 60 {
            let tail = &body[ret_off - 60..ret_off];
            for j in (0..tail.len().saturating_sub(5)).rev() {
                if tail[j] == 0xE8 {
                    let rel = i32::from_le_bytes([
                        tail[j + 1],
                        tail[j + 2],
                        tail[j + 3],
                        tail[j + 4],
                    ]);
                    let dst = (fb + (ret_off - 60 + j) as u32)
                        .wrapping_add(5)
                        .wrapping_add(rel as u32);
                    if pe.is_text_rva(dst) && !wrap_cands.contains(&dst) {
                        wrap_cands.push(dst);
                    }
                }
            }
        }
    }
    // Also collect all small direct callees of `render_message_row` (Canary 2.0 101784+ puts `wrap` before cold unwind stubs)
    for j in 0..body.len().saturating_sub(5) {
        if body[j] == 0xE8 {
            let rel = i32::from_le_bytes([body[j + 1], body[j + 2], body[j + 3], body[j + 4]]);
            let dst = (fb + j as u32).wrapping_add(5).wrapping_add(rel as u32);
            if pe.is_text_rva(dst) && !wrap_cands.contains(&dst) {
                if let Some((wfb, wfe)) = pe.enclosing_function(dst) {
                    if wfb == dst && (80..=320).contains(&(wfe - wfb)) {
                        wrap_cands.push(dst);
                    }
                }
            }
        }
    }

    for wrap_rva in wrap_cands {
        let wlen = pe
            .enclosing_function(wrap_rva)
            .map(|(wb, we)| ((we - wb) as usize).min(320))
            .unwrap_or(260);
        if let Some(wb) = pe.text_slice(wrap_rva, wlen) {
            let mut wcalls: Vec<u32> = Vec::new();
            for j in 0..wb.len().saturating_sub(5) {
                if wb[j] == 0xE8 {
                    let rel = i32::from_le_bytes([
                        wb[j + 1],
                        wb[j + 2],
                        wb[j + 3],
                        wb[j + 4],
                    ]);
                    let dst = (wrap_rva + j as u32)
                        .wrapping_add(5)
                        .wrapping_add(rel as u32);
                    if pe.is_text_rva(dst) {
                        wcalls.push(dst);
                    }
                }
            }
            // Verify doubled `push_child` at end of `wrap` (last two calls identical)
            if wcalls.len() >= 6 && wcalls[wcalls.len() - 1] == wcalls[wcalls.len() - 2] {
                ui.push_child_rva = Some(wcalls[wcalls.len() - 1]);
                if ui.new_boxed_div_rva.is_none() {
                    ui.new_boxed_div_rva = Some(wcalls[1]);
                }
                // Inspect `wcalls[2]` (`flex`), `wcalls[3]` (`flex_col`), `wcalls[4]` (`w_full`)
                for &cand in &wcalls[2..5] {
                    if let Some(cb) = pe.text_slice(cand, 52) {
                        if style_mut_rva.is_none() {
                            for k in 16..cb.len().saturating_sub(5) {
                                if cb[k] == 0xE8 {
                                    let r2 = i32::from_le_bytes([
                                        cb[k + 1],
                                        cb[k + 2],
                                        cb[k + 3],
                                        cb[k + 4],
                                    ]);
                                    let sm = (cand + k as u32)
                                        .wrapping_add(5)
                                        .wrapping_add(r2 as u32);
                                    if pe.is_text_rva(sm) {
                                        style_mut_rva = Some(sm);
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                ui.flex_rva = Some(wcalls[2]);
                ui.flex_col_rva = Some(wcalls[3]);
                ui.w_full_rva = Some(wcalls[4]);
                break;
            }
        }
    }

    // 3b. Fallback (Beta 0.1): scan direct calls inside `render_message_row` for `push_child` & `style_mut`
    if ui.push_child_rva.is_none() || style_mut_rva.is_none() {
        const PUSH_CHILD_SIG: [u8; 16] = [
            0x48, 0x83, 0xEC, 0x48, 0x48, 0x8D, 0x44, 0x24, 0x28, 0x83, 0x20, 0x00, 0x48, 0x89,
            0x50, 0x08,
        ];
        const FLAG_SETTER_PROL: [u8; 16] = [
            0x55, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x8D, 0x6C, 0x24, 0x30, 0x48, 0xC7, 0x45, 0xF8,
            0xFE, 0xFF,
        ];
        for j in 0..body.len().saturating_sub(5) {
            if body[j] == 0xE8 {
                let rel = i32::from_le_bytes([body[j + 1], body[j + 2], body[j + 3], body[j + 4]]);
                let dst = (fb + j as u32).wrapping_add(5).wrapping_add(rel as u32);
                if let Some(tb) = pe.text_slice(dst, 52) {
                    if ui.push_child_rva.is_none() && tb[..16] == PUSH_CHILD_SIG {
                        ui.push_child_rva = Some(dst);
                    }
                    if style_mut_rva.is_none()
                        && tb[..16] == FLAG_SETTER_PROL
                        && find_subslice(tb, &[0xC6, 0x80]).is_some()
                    {
                        for k in 18..tb.len().saturating_sub(5) {
                            if tb[k] == 0xE8 {
                                let r2 = i32::from_le_bytes([
                                    tb[k + 1],
                                    tb[k + 2],
                                    tb[k + 3],
                                    tb[k + 4],
                                ]);
                                let sm = (dst + k as u32).wrapping_add(5).wrapping_add(r2 as u32);
                                if pe.is_text_rva(sm) {
                                    style_mut_rva = Some(sm);
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 4. Resolve `push_shared_string` (`tag = 1`: `C7 02 01 00 00 00`) with 24-byte `SharedString`
    //    load (`0F 10 02` + `48 8B 42 10`) within +-0x1500 of `push_child`.
    if let Some(pc_rva) = ui.push_child_rva {
        let pc_off = (pc_rva - trva) as usize;
        let ranges = [
            (pc_off, (pc_off + 0x1500).min(text.len())),
            (pc_off.saturating_sub(0x1500), pc_off),
        ];
        'find_push_text: for (lo, hi) in ranges {
            let mut pos = lo;
            while pos + 6 <= hi {
                if let Some(rel_pos) =
                    find_subslice(&text[pos..hi], &[0xC7, 0x02, 0x01, 0x00, 0x00, 0x00])
                {
                    let abs = pos + rel_pos;
                    let pre = &text[abs.saturating_sub(48)..abs];
                    if find_subslice(pre, &[0x0F, 0x10, 0x02]).is_some()
                        && find_subslice(pre, &[0x48, 0x8B, 0x42, 0x10]).is_some()
                    {
                        let hit_rva = trva + abs as u32;
                        if let Some((pfb, _)) = pe.enclosing_function(hit_rva) {
                            ui.push_text_rva = Some(pfb);
                            break 'find_push_text;
                        }
                        for k in (abs.saturating_sub(64)..abs).rev() {
                            if text[k..k + 4] == [0x48, 0x83, 0xEC, 0x68]
                                || text[k..k + 4] == [0x55, 0x48, 0x81, 0xEC]
                            {
                                ui.push_text_rva = Some(trva + k as u32);
                                break 'find_push_text;
                            }
                        }
                    }
                    pos = abs + 6;
                } else {
                    break;
                }
            }
        }
    }

    // 5. Resolve `style_mut`, `pad_top_off`, `text_color`, `bg`, `font_size` (+0x38), `line_height` (+0x58),
    //    `gap`, `rounded`, `flex`, `flex_wrap`, `flex_col`, `w_full` directly from `style_mut` callers!
    if let Some(sm_rva) = style_mut_rva {
        ui.style_mut_rva = Some(sm_rva);
        let sm_off = (sm_rva - trva) as usize;
        let lo = sm_off.saturating_sub(0x20_0000);
        let hi = (sm_off + 0x8_0000).min(text.len());
        let ch = &text[lo..hi];
        let mut flex_off: Option<u32> = None;
        let mut flag1_setters: Vec<(u32, u32)> = Vec::new(); // (fn_rva, field_off)

        for j in 0..ch.len().saturating_sub(48) {
            if ch[j] != 0xE8 {
                continue;
            }
            let rel = i32::from_le_bytes([ch[j + 1], ch[j + 2], ch[j + 3], ch[j + 4]]);
            let call_rva = trva + (lo + j) as u32;
            if call_rva.wrapping_add(5).wrapping_add(rel as u32) != sm_rva {
                continue;
            }
            let Some((fn_start, _)) = pe.enclosing_function(call_rva) else {
                continue;
            };
            let post = &ch[j + 5..j + 45];

            // `text_color(node, *const Hsla)`: `90 C7 80 <off:u32> 01 00 00 00 0F 10 06 0F 11 80` (off < 0x100)
            if ui.text_color_rva.is_none()
                && post[0..3] == [0x90, 0xC7, 0x80]
                && post[7..17]
                    == [0x01, 0x00, 0x00, 0x00, 0x0F, 0x10, 0x06, 0x0F, 0x11, 0x80]
            {
                let offv = u32::from_le_bytes([post[3], post[4], post[5], post[6]]);
                if offv < 0x100 {
                    ui.text_color_rva = Some(fn_start);
                }
            }

            // `bg(node, *const Hsla)`: `0F 10 06 0F 11 80` + `0F 57 C0 0F 11 80`
            if ui.bg_rva.is_none()
                && find_subslice(post, &[0x0F, 0x10, 0x06, 0x0F, 0x11, 0x80]).is_some()
                && find_subslice(post, &[0x0F, 0x57, 0xC0, 0x0F, 0x11, 0x80]).is_some()
            {
                ui.bg_rva = Some(fn_start);
            }

            // `font_size(node, f32)` (+0x38):
            //   Stable/Beta: `90 83 60 38 00 F3 0F 11 70 3C`
            //   Canary:      `90 C7 40 38 00 00 00 00 F3 0F 11 70 3C`
            if ui.font_size_rva.is_none()
                && ((post[0..10] == [0x90, 0x83, 0x60, 0x38, 0x00, 0xF3, 0x0F, 0x11, 0x70, 0x3C])
                    || (post[0..13]
                        == [
                            0x90, 0xC7, 0x40, 0x38, 0x00, 0x00, 0x00, 0x00, 0xF3, 0x0F, 0x11, 0x70,
                            0x3C,
                        ]))
            {
                ui.font_size_rva = Some(fn_start);
            }

            // `line_height(node, f32)` (+0x58): `90 66 0F 7E F1 48 C1 E1 20 48 89 48 58`
            if ui.line_height_rva.is_none()
                && post[0..13]
                    == [
                        0x90, 0x66, 0x0F, 0x7E, 0xF1, 0x48, 0xC1, 0xE1, 0x20, 0x48, 0x89, 0x48,
                        0x58,
                    ]
            {
                ui.line_height_rva = Some(fn_start);
            }

            // `rounded(node, f32)`: `90 83 A0 <off:u32> 00 F3 0F 11 B0 <off+4:u32>`
            if ui.rounded_rva.is_none()
                && post[0..3] == [0x90, 0x83, 0xA0]
                && post[7..12] == [0x00, 0xF3, 0x0F, 0x11, 0xB0]
            {
                let off1 = u32::from_le_bytes([post[3], post[4], post[5], post[6]]);
                let off2 = u32::from_le_bytes([post[12], post[13], post[14], post[15]]);
                if off2 == off1 + 4 && (0x110..=0x170).contains(&off1) {
                    ui.rounded_rva = Some(fn_start);
                }
            }

            // `gap(node, f32)` & `p(node, f32)` (extracts `padding.top` offset for `boxed_set_padding`!):
            // `90 66 0F 7E F1 48 C1 E1 20 48 89 88 <off1:u32> 48 89 88 <off2:u32>`
            if post[0..12]
                == [
                    0x90, 0x66, 0x0F, 0x7E, 0xF1, 0x48, 0xC1, 0xE1, 0x20, 0x48, 0x89, 0x88,
                ]
            {
                let off1 = u32::from_le_bytes([post[12], post[13], post[14], post[15]]);
                if post[16..19] == [0x48, 0x89, 0x88] {
                    let off2 = u32::from_le_bytes([post[19], post[20], post[21], post[22]]);
                    if off2 == off1 + 8 && post[23..26] == [0x48, 0x8B, 0x45] {
                        if ui.gap_rva.is_none() && (0x1B0..=0x1E0).contains(&off1) {
                            ui.gap_rva = Some(fn_start);
                        }
                    } else if off2 == off1 + 0x10 && (0x180..=0x230).contains(&off1) {
                        // `p()` writes top (+0), bottom (+0x10), left (+0x18), right (+0x08)
                        if ui.pad_top_off == 0 {
                            ui.pad_top_off = off1;
                        }
                    }
                }
            }

            // Single-byte flag setters (`flex`, `flex_wrap`, `flex_col`, `w_full`):
            // `90 C6 80 <off:u32> <val:u8> 48 8B 45`
            if post[0..3] == [0x90, 0xC6, 0x80] && post[8..11] == [0x48, 0x8B, 0x45] {
                let offv = u32::from_le_bytes([post[3], post[4], post[5], post[6]]);
                let val = post[7];
                if (0x260..=0x2B0).contains(&offv) {
                    if val == 0 {
                        if ui.flex_rva.is_none() {
                            ui.flex_rva = Some(fn_start);
                        }
                        flex_off = Some(offv);
                    } else if val == 1 {
                        flag1_setters.push((fn_start, offv));
                    }
                }
            }
        }

        // Map `flex_wrap` (`flex_off + 1`), `flex_col` (`flex_off + 2`), `w_full` (`flex_off + 3`)
        // only when `flex_off + 1..=3` all exist (Stable 2.0: 0x275..0x278, Canary 2.0: 0x28d..0x290).
        if let Some(fo) = flex_off {
            let has_triple = flag1_setters.iter().any(|(_, o)| *o == fo + 1)
                && flag1_setters.iter().any(|(_, o)| *o == fo + 2)
                && flag1_setters.iter().any(|(_, o)| *o == fo + 3);
            if has_triple {
                for (fn_rva, offv) in &flag1_setters {
                    if *offv == fo + 1 && ui.flex_wrap_rva.is_none() {
                        ui.flex_wrap_rva = Some(*fn_rva);
                    } else if *offv == fo + 2 && ui.flex_col_rva.is_none() {
                        ui.flex_col_rva = Some(*fn_rva);
                    } else if *offv == fo + 3 && ui.w_full_rva.is_none() {
                        ui.w_full_rva = Some(*fn_rva);
                    }
                }
            }
        }
        // Beta fallback where `flex_col` and `flex` share offset ranges (`0x275..0x278`)
        if ui.flex_col_rva.is_none() || ui.flex_wrap_rva.is_none() || ui.w_full_rva.is_none() {
            for (fn_rva, offv) in &flag1_setters {
                if *offv == 0x276 && ui.flex_wrap_rva.is_none() {
                    ui.flex_wrap_rva = Some(*fn_rva);
                } else if *offv == 0x277 && ui.flex_col_rva.is_none() {
                    ui.flex_col_rva = Some(*fn_rva);
                } else if *offv == 0x278 && ui.w_full_rva.is_none() {
                    ui.w_full_rva = Some(*fn_rva);
                }
            }
        }
    }

    ui
}

pub fn verify_signatures(pe: &PeView) -> ResolvedMsgLog {
    let (ready_rva, mut c_rva, mut d_rva, u_rva) =
        if let Some((r, c, d, u)) = resolve_dispatch_from_rdata(pe) {
            (r, Some(c), Some(d), Some(u))
        } else {
            (None, None, None, None)
        };

    if c_rva.is_none() {
        let h = scan_aob(pe.text, PAT_MSG_CREATE);
        if h.len() == 1 {
            c_rva = Some(pe.text_rva + h[0] as u32);
        }
    }
    if d_rva.is_none() {
        let h = scan_aob(pe.text, PAT_MSG_DELETE);
        if h.len() == 1 {
            d_rva = Some(pe.text_rva + h[0] as u32);
        }
    }

    let resolve_run_color_rva = resolve_foreground_run_color(pe);
    let chat_ui = resolve_chat_ui_hooks(pe);

    ResolvedMsgLog {
        ready_rva,
        msg_create_rva: c_rva,
        msg_delete_rva: d_rva,
        msg_update_rva: u_rva,
        resolve_run_color_rva,
        chat_ui,
    }
}

pub unsafe fn init(base: usize, pe: &PeView, store_path: PathBuf) {
    load_store_from_disk(store_path);
    let res = verify_signatures(pe);

    // Populate native client-only `BoxedDiv` function pointers
    let ui = res.chat_ui;
    let store_va = |slot: &AtomicUsize, rva_opt: Option<u32>| {
        if let Some(rva) = rva_opt {
            slot.store(base + rva as usize, Ordering::Release);
        }
    };
    store_va(&FN_NEW_BOXED_DIV, ui.new_boxed_div_rva);
    store_va(&FN_BOXED_STYLE_MUT, ui.style_mut_rva);
    BOXED_PAD_TOP_OFF.store(ui.pad_top_off, Ordering::Release);
    store_va(&FN_BOXED_FLEX, ui.flex_rva);
    store_va(&FN_BOXED_FLEX_COL, ui.flex_col_rva);
    store_va(&FN_BOXED_FLEX_WRAP, ui.flex_wrap_rva);
    store_va(&FN_BOXED_W_FULL, ui.w_full_rva);
    store_va(&FN_BOXED_TEXT_COLOR, ui.text_color_rva);
    store_va(&FN_BOXED_BG, ui.bg_rva);
    store_va(&FN_BOXED_FONT_SIZE, ui.font_size_rva);
    store_va(&FN_BOXED_LINE_HEIGHT, ui.line_height_rva);
    store_va(&FN_BOXED_GAP, ui.gap_rva);
    store_va(&FN_BOXED_ROUNDED, ui.rounded_rva);
    store_va(&FN_BOXED_PUSH_CHILD, ui.push_child_rva);
    store_va(&FN_BOXED_PUSH_TEXT, ui.push_text_rva);

    let mut installed = 0u32;
    let mut row_ok = false;
    let mut color_ok = false;

    let specs: &[(&str, Option<u32>, usize, &AtomicUsize)] = &[
        (
            "READY",
            res.ready_rva,
            detour_ready as *const () as usize,
            &ORIG_READY,
        ),
        (
            "MESSAGE_UPDATE",
            res.msg_update_rva,
            detour_message_update as *const () as usize,
            &ORIG_MSG_UPDATE,
        ),
        (
            "MESSAGE_CREATE",
            res.msg_create_rva,
            detour_message_create as *const () as usize,
            &ORIG_MSG_CREATE,
        ),
        (
            "MESSAGE_DELETE",
            res.msg_delete_rva,
            detour_message_delete as *const () as usize,
            &ORIG_MSG_DELETE,
        ),
        (
            "render_message_row",
            ui.render_msg_row_rva,
            detour_render_message_row as *const () as usize,
            &ORIG_RENDER_MSG_ROW,
        ),
        (
            "resolve_run_color",
            res.resolve_run_color_rva,
            detour_resolve_run_color as *const () as usize,
            &ORIG_RESOLVE_RUN_COLOR,
        ),
    ];

    for &(name, rva_opt, detour_addr, orig_slot) in specs {
        let Some(rva) = rva_opt else {
            crate::log_line(&format!("[msglog] WARN: could not resolve {name}"));
            continue;
        };
        let target = base + rva as usize;
        match detour::install_hook(target, detour_addr) {
            Ok(h) => {
                orig_slot.store(h.trampoline, Ordering::Release);
                installed += 1;
                if name == "render_message_row" {
                    row_ok = true;
                } else if name == "resolve_run_color" {
                    color_ok = true;
                }
                crate::log_line(&format!(
                    "[msglog] Hooked {name:24} @ 0x{target:x} (rva=0x{rva:x}, stolen={}B)",
                    h.stolen_len
                ));
            }
            Err(e) => {
                crate::log_line(&format!("[msglog] ERROR hooking {name}: {e}"));
            }
        }
    }

    RED_HOOK_ACTIVE.store(row_ok && color_ok, Ordering::Release);
    CLIENT_UI_ACTIVE.store(row_ok && ui.core_ready(), Ordering::Release);
    HOOKS_ACTIVE.store(installed, Ordering::Release);
    crate::log_line(&format!(
        "[msglog] Ready (100% client-only): {installed}/6 hooks active (client_ui={}, fg_red_text={}).",
        CLIENT_UI_ACTIVE.load(Ordering::Relaxed),
        RED_HOOK_ACTIVE.load(Ordering::Relaxed),
    ));
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_iso8601_timestamp_accuracy() {
        assert_eq!(parse_iso8601_unix("2026-12-11T17:00:00.000000+00:00"), 1_797_008_400);
        assert_eq!(parse_iso8601_unix("1970-01-01T00:00:00Z"), 0);
        let hhmm = format_hhmm(1_797_008_400);
        assert_eq!(hhmm.len(), 5);
        assert_eq!(&hhmm[2..3], ":");
        let h: u32 = hhmm[0..2].parse().unwrap();
        let m: u32 = hhmm[3..5].parse().unwrap();
        assert!(h < 24 && m < 60);
    }

    #[test]
    fn neutralize_nonce_preserves_valid_json() {
        let raw = r#"{"id":"2","channel_id":"1","nonce":"999","content":"hi"}"#;
        let patched = neutralize_json_nonce(raw).unwrap();
        assert_eq!(
            patched,
            r#"{"id":"2","channel_id":"1","nonce":null,"content":"hi"}"#
        );
    }

    #[test]
    fn attachments_and_author_extraction() {
        let raw = r#"{"id":"1","channel_id":"2","flags":64,"author":{"id":"42","username":"botman","bot":true},"attachments":[{"id":"a1","filename":"pic.png","url":"https://cdn/pic.png"}]}"#;
        let (name, aid, is_bot) = extract_author_info(raw);
        assert_eq!(name.as_deref(), Some("botman"));
        assert_eq!(aid.as_deref(), Some("42"));
        assert!(is_bot);
        assert_eq!(json_field_u64(raw, "flags"), Some(64));
        let atts = json_field_attachments(raw).unwrap();
        assert_eq!(atts.len(), 1);
        assert_eq!(atts[0].filename, "pic.png");
    }

    #[test]
    fn fast_u64_index_tracks_edits_and_deletes_without_mutating_raw() {
        let mut c = MessageCache::new();
        let cfg = LeetcordConfig::default();
        c.insert_created(
            "10".into(),
            "123456789012345678".into(),
            None,
            Some("alice".into()),
            Some("1".into()),
            false,
            false,
            None,
            "original text".into(),
            Vec::new(),
            "{}".into(),
        );
        assert!(c.lookup_notable_by_u64(123456789012345678).is_none());

        let (is_edit, _, prev) = c.record_update(
            "10".into(),
            "123456789012345678".into(),
            None,
            None,
            None,
            false,
            false,
            Some("edited text".into()),
            None,
            1_700_000_000,
            &cfg,
        );
        assert!(is_edit);
        assert_eq!(prev, "original text");
        let found = c.lookup_notable_by_u64(123456789012345678).unwrap();
        assert_eq!(found.latest_raw, "edited text");
        assert_eq!(found.edit_history.len(), 1);
        assert_eq!(found.edit_history[0].content, "original text");
    }

    #[test]
    fn store_v2_round_trip_preserves_timestamps_attachments_and_author() {
        let orig = vec![CachedMsg {
            channel_id: "123".into(),
            msg_id: "456".into(),
            guild_id: "789".into(),
            author: "bzeur".into(),
            author_id: "42".into(),
            is_bot: false,
            is_ephemeral: false,
            nonce: String::new(),
            latest_raw: "new | line\n2".into(),
            edit_history: vec![
                EditVersion {
                    content: "old | v1".into(),
                    timestamp_unix: 1_700_000_001,
                },
                EditVersion {
                    content: "old v2".into(),
                    timestamp_unix: 1_700_000_050,
                },
            ],
            attachments: Vec::new(),
            deleted_attachments: vec![LoggedAttachment {
                id: "att1".into(),
                filename: "secret | img.png".into(),
                url: "https://cdn/secret.png".into(),
                deleted: true,
            }],
            raw_create_json: r#"{"id":"456","channel_id":"123","content":"old | v1"}"#.into(),
            deleted: true,
            deleted_at_unix: 1_700_000_100,
        }];
        let txt = serialize_store(&orig);
        let parsed = deserialize_store(&txt);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].author_id, "42");
        assert_eq!(parsed[0].edit_history.len(), 2);
        assert_eq!(parsed[0].edit_history[0].timestamp_unix, 1_700_000_001);
        assert_eq!(parsed[0].edit_history[0].content, "old | v1");
        assert_eq!(parsed[0].deleted_attachments.len(), 1);
        assert_eq!(parsed[0].deleted_attachments[0].filename, "secret | img.png");
        assert_eq!(parsed[0].deleted_at_unix, 1_700_000_100);
        assert!(parsed[0].deleted);
    }

    #[test]
    fn query_filters_first_sorts_by_event_time_skips_empty_stubs_and_previews_embeds() {
        let mut c = MessageCache::new();
        let cfg = LeetcordConfig::default();

        // 1. Insert an edited message first (older create time, newer edit time)
        c.insert_created(
            "ch1".into(),
            "100".into(),
            None,
            Some("alice".into()),
            Some("1".into()),
            false,
            false,
            None,
            "hello".into(),
            Vec::new(),
            r#"{"id":"100","content":"hello"}"#.into(),
        );
        c.record_update(
            "ch1".into(),
            "100".into(),
            None,
            None,
            None,
            false,
            false,
            Some("hello world".into()),
            None,
            1_700_000_500,
            &cfg,
        );

        // 2. Insert 20 deleted bot embed-only messages with earlier event timestamps
        for i in 0..20u64 {
            let mid = format!("{}", 200 + i);
            c.insert_created(
                "ch2".into(),
                mid.clone(),
                None,
                Some("botuser".into()),
                Some("99".into()),
                true,
                false,
                None,
                String::new(),
                Vec::new(),
                r#"{"embeds":[{"title":"ALERT","description":"Safety notice"}]}"#.into(),
            );
            let key = ("ch2".to_string(), mid);
            if let Some(m) = c.map.get_mut(&key) {
                m.deleted = true;
                m.deleted_at_unix = 1_700_000_100 + i;
            }
        }

        // 3. Insert an empty scrollback deleted stub — must NOT appear in persistable/query!
        let _ = c.mark_deleted("ch3", "999", None, true);

        let all_page = query_cache_messages(&c, HistoryFilter::All, false, "", 0, 8);
        assert_eq!(all_page.all_count, 21); // 1 edited + 20 bot deletes, empty stub excluded!
        assert_eq!(all_page.deleted_count, 20);
        assert_eq!(all_page.edited_count, 1);
        assert_eq!(all_page.items.len(), 8);
        // Newest event (alice's edit at 1_700_000_500) MUST be first!
        assert_eq!(all_page.items[0].msg_id, "100");
        // Embed-only bot message must have a readable preview instead of blank!
        assert!(all_page.items[1].display_content.contains("[Embed] ALERT"));

        // Filtering by Edited MUST find alice even with 20 deleted bot messages present!
        let edited_page = query_cache_messages(&c, HistoryFilter::Edited, false, "", 0, 8);
        assert_eq!(edited_page.filtered_total, 1);
        assert_eq!(edited_page.items[0].msg_id, "100");

        // Hide bots must filter out all 20 bot entries!
        let no_bots = query_cache_messages(&c, HistoryFilter::All, true, "", 0, 8);
        assert_eq!(no_bots.all_count, 1);
        assert_eq!(no_bots.items[0].author, "alice");
    }
}
