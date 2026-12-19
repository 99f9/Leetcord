//! Discord Phoenix User Settings + Native GPUI/Mana Offset Resolver & Auto-Offset Finder.
//!
//! Resolution order:
//!   1. Local cache (`leetcord_offsets.json`) for the exact Discord.exe version
//!   2. GitHub `offsets.json` (https://raw.githubusercontent.com/99f9/leetcord/main/offsets.json)
//!   3. Live Auto-Offset Finder (zero hardcoded RVAs; scans `.rdata`/`.text`/`.pdata`
//!      using immutable string anchors and structural control-flow tracing), then caches the result.

#![allow(dead_code)]

use std::ffi::c_void;
use std::fs;
use std::path::Path;
use std::ptr;

pub const GITHUB_OFFSETS_URL: &str =
    "https://raw.githubusercontent.com/99f9/leetcord/main/offsets.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffsetSource {
    GitHub,
    Cache,
    AutoFinder,
}

impl OffsetSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            OffsetSource::GitHub => "github",
            OffsetSource::Cache => "cache",
            OffsetSource::AutoFinder => "auto-finder",
        }
    }

    pub fn display_label(&self) -> &'static str {
        match self {
            OffsetSource::GitHub => "GitHub DB",
            OffsetSource::Cache => "Local Cache",
            OffsetSource::AutoFinder => "Auto-Finder",
        }
    }
}

#[derive(Clone, Debug)]
pub struct SettingsOffsets {
    pub version: String,
    pub source: OffsetSource,
    // Settings sidebar & section hooks
    pub category_table_rva: u32,
    pub staff_category_index: u32,
    pub injected_section_id: u8,
    pub sidebar_main_rva: u32,
    pub section_visible_pred_rva: u32,
    pub category_header_render_rva: u32,
    pub section_title_rva: u32,
    pub shared_string_from_rva: u32,
    pub section_main_rva: u32,
    pub section_id_offset: u32,
    /// True on Canary 2.0.102020+ where `host::section::main` is wrapped in a profiling closure
    /// (`fn(out, span_id, env)` where `env[0] = user_settings` and `env[4] = cx`).
    pub section_main_env_abi: bool,
    pub try_redirect_section_rva: u32,
    pub sync_section_panel_rva: u32,
    /// `UserSettings::panel_for_section` (Phoenix 2.0+ declarative settings panels: sub-tabs
    /// like `Overrides` / `Logging`). Returning `None` for Leetcord tabs prevents stray sub-items.
    pub panel_for_section_rva: u32,
    /// `HashMap<SettingsSection, Rc<dyn SectionRenderer>>::contains_key` called by the unified
    /// SettingsHost v2/legacy dispatcher. Returning `0` for Leetcord tabs forces all 5 tabs
    /// through `host::section::main` instead of Discord's migrated v2 panels (Experiments / Devices / MFA).
    pub v2_section_contains_key_rva: u32,
    pub canonical_section_rva: u32,
    pub parent_section_rva: u32,
    pub empty_any_element_rva: u32,
    pub user_settings_drop_rva: u32,
    // Native GPUI & Mana UI builders
    pub gpui_div_rva: u32,
    pub div_into_any_rva: u32,
    pub shared_string_into_any_rva: u32,
    pub div_push_any_rva: u32,
    pub div_style_rva: u32,
    pub style_shift: u32,
    pub mana_text_new_rva: u32,
    pub div_child_mana_text_rva: u32,
    pub mana_button_new_rva: u32,
    pub div_child_mana_button_rva: u32,
    pub mana_button_variant_off: u32,
    pub mana_button_size_off: u32,
    pub mana_button_on_click_off: u32,
    pub rgba_to_hsla_rva: u32,
    pub app_notify_rva: u32,
    pub panic_location_rva: u32,
    pub scan_ms: u64,
}

impl SettingsOffsets {
    pub fn resolved_count(&self) -> usize {
        let vals = [
            self.section_visible_pred_rva,
            self.category_header_render_rva,
            self.section_title_rva,
            self.shared_string_from_rva,
            self.section_main_rva,
            self.try_redirect_section_rva,
            self.sync_section_panel_rva,
            self.panel_for_section_rva,
            self.v2_section_contains_key_rva,
            self.canonical_section_rva,
            self.parent_section_rva,
            self.empty_any_element_rva,
            self.user_settings_drop_rva,
            self.gpui_div_rva,
            self.div_into_any_rva,
            self.shared_string_into_any_rva,
            self.div_push_any_rva,
            self.div_style_rva,
            self.mana_text_new_rva,
            self.div_child_mana_text_rva,
            self.mana_button_new_rva,
            self.div_child_mana_button_rva,
            self.rgba_to_hsla_rva,
            self.app_notify_rva,
        ];
        vals.iter().filter(|&&v| v != 0).count()
    }

    pub const TOTAL_COUNT: usize = 24;
    pub const CACHE_SCHEMA: u32 = 2;

    pub fn to_json(&self) -> String {
        format!(
            concat!(
                "{{\n",
                "  \"schema\": {},\n",
                "  \"version\": \"{}\",\n",
                "  \"source\": \"{}\",\n",
                "  \"category_table_rva\": \"0x{:x}\",\n",
                "  \"staff_category_index\": {},\n",
                "  \"injected_section_id\": \"0x{:02x}\",\n",
                "  \"sidebar_main_rva\": \"0x{:x}\",\n",
                "  \"section_visible_pred_rva\": \"0x{:x}\",\n",
                "  \"category_header_render_rva\": \"0x{:x}\",\n",
                "  \"section_title_rva\": \"0x{:x}\",\n",
                "  \"shared_string_from_rva\": \"0x{:x}\",\n",
                "  \"section_main_rva\": \"0x{:x}\",\n",
                "  \"section_id_offset\": \"0x{:x}\",\n",
                "  \"section_main_env_abi\": {},\n",
                "  \"try_redirect_section_rva\": \"0x{:x}\",\n",
                "  \"sync_section_panel_rva\": \"0x{:x}\",\n",
                "  \"panel_for_section_rva\": \"0x{:x}\",\n",
                "  \"v2_section_contains_key_rva\": \"0x{:x}\",\n",
                "  \"canonical_section_rva\": \"0x{:x}\",\n",
                "  \"parent_section_rva\": \"0x{:x}\",\n",
                "  \"empty_any_element_rva\": \"0x{:x}\",\n",
                "  \"user_settings_drop_rva\": \"0x{:x}\",\n",
                "  \"gpui_div_rva\": \"0x{:x}\",\n",
                "  \"div_into_any_rva\": \"0x{:x}\",\n",
                "  \"shared_string_into_any_rva\": \"0x{:x}\",\n",
                "  \"div_push_any_rva\": \"0x{:x}\",\n",
                "  \"div_style_rva\": \"0x{:x}\",\n",
                "  \"style_shift\": \"0x{:x}\",\n",
                "  \"mana_text_new_rva\": \"0x{:x}\",\n",
                "  \"div_child_mana_text_rva\": \"0x{:x}\",\n",
                "  \"mana_button_new_rva\": \"0x{:x}\",\n",
                "  \"div_child_mana_button_rva\": \"0x{:x}\",\n",
                "  \"mana_button_variant_off\": \"0x{:x}\",\n",
                "  \"mana_button_size_off\": \"0x{:x}\",\n",
                "  \"mana_button_on_click_off\": \"0x{:x}\",\n",
                "  \"rgba_to_hsla_rva\": \"0x{:x}\",\n",
                "  \"app_notify_rva\": \"0x{:x}\",\n",
                "  \"panic_location_rva\": \"0x{:x}\"\n",
                "}}\n"
            ),
            Self::CACHE_SCHEMA,
            self.version,
            self.source.as_str(),
            self.category_table_rva,
            self.staff_category_index,
            self.injected_section_id,
            self.sidebar_main_rva,
            self.section_visible_pred_rva,
            self.category_header_render_rva,
            self.section_title_rva,
            self.shared_string_from_rva,
            self.section_main_rva,
            self.section_id_offset,
            self.section_main_env_abi,
            self.try_redirect_section_rva,
            self.sync_section_panel_rva,
            self.panel_for_section_rva,
            self.v2_section_contains_key_rva,
            self.canonical_section_rva,
            self.parent_section_rva,
            self.empty_any_element_rva,
            self.user_settings_drop_rva,
            self.gpui_div_rva,
            self.div_into_any_rva,
            self.shared_string_into_any_rva,
            self.div_push_any_rva,
            self.div_style_rva,
            self.style_shift,
            self.mana_text_new_rva,
            self.div_child_mana_text_rva,
            self.mana_button_new_rva,
            self.div_child_mana_button_rva,
            self.mana_button_variant_off,
            self.mana_button_size_off,
            self.mana_button_on_click_off,
            self.rgba_to_hsla_rva,
            self.app_notify_rva,
            self.panic_location_rva,
        )
    }
}

/// Abstract view over either a live mapped PE image in memory or a PE file loaded from disk.
pub struct PeView<'a> {
    pub image_base: u64,
    pub text: &'a [u8],
    pub text_rva: u32,
    pub rdata: &'a [u8],
    pub rdata_rva: u32,
    pub pdata: &'a [u8],
}

impl<'a> PeView<'a> {
    pub unsafe fn from_loaded_module(base: usize) -> Option<Self> {
        let p = base as *const u8;
        if *p != b'M' || *p.add(1) != b'Z' {
            return None;
        }
        let e_lfanew = ptr::read_unaligned(p.add(0x3C) as *const u32) as usize;
        if ptr::read_unaligned(p.add(e_lfanew) as *const u32) != 0x0000_4550 {
            return None;
        }
        let num_sec = ptr::read_unaligned(p.add(e_lfanew + 6) as *const u16) as usize;
        let opt_size = ptr::read_unaligned(p.add(e_lfanew + 20) as *const u16) as usize;
        let opt = p.add(e_lfanew + 24);
        let exc_rva = ptr::read_unaligned(opt.add(0x88) as *const u32);
        let exc_sz = ptr::read_unaligned(opt.add(0x8C) as *const u32) as usize;
        let sec_table = opt.add(opt_size);

        let mut text: Option<(&'a [u8], u32)> = None;
        let mut rdata: Option<(&'a [u8], u32)> = None;
        let mut pdata: Option<&'a [u8]> = if exc_rva != 0 && exc_sz >= 12 {
            Some(std::slice::from_raw_parts(p.add(exc_rva as usize), exc_sz))
        } else {
            None
        };

        for i in 0..num_sec {
            let sh = sec_table.add(i * 40);
            let name = std::slice::from_raw_parts(sh, 8);
            let vsz = ptr::read_unaligned(sh.add(8) as *const u32) as usize;
            let vrva = ptr::read_unaligned(sh.add(12) as *const u32);
            let slice = std::slice::from_raw_parts(p.add(vrva as usize), vsz);
            if name.starts_with(b".text\0") && text.is_none() {
                text = Some((slice, vrva));
            } else if name.starts_with(b".rdata\0") && rdata.is_none() {
                rdata = Some((slice, vrva));
            } else if name.starts_with(b".pdata\0") && pdata.is_none() {
                pdata = Some(slice);
            }
        }

        let (text, text_rva) = text?;
        let (rdata, rdata_rva) = rdata?;
        let pdata = pdata?;
        Some(PeView {
            image_base: base as u64,
            text,
            text_rva,
            rdata,
            rdata_rva,
            pdata,
        })
    }

    pub fn from_disk_bytes(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() < 0x200 || bytes[0] != b'M' || bytes[1] != b'Z' {
            return None;
        }
        let e_lfanew = u32::from_le_bytes(bytes[0x3C..0x40].try_into().ok()?) as usize;
        if e_lfanew + 264 > bytes.len() || &bytes[e_lfanew..e_lfanew + 4] != b"PE\0\0" {
            return None;
        }
        let num_sec = u16::from_le_bytes(bytes[e_lfanew + 6..e_lfanew + 8].try_into().ok()?) as usize;
        let opt_size =
            u16::from_le_bytes(bytes[e_lfanew + 20..e_lfanew + 22].try_into().ok()?) as usize;
        let opt_off = e_lfanew + 24;
        let image_base = u64::from_le_bytes(bytes[opt_off + 24..opt_off + 32].try_into().ok()?);
        let exc_rva = u32::from_le_bytes(bytes[opt_off + 0x88..opt_off + 0x8C].try_into().ok()?);
        let exc_sz = u32::from_le_bytes(bytes[opt_off + 0x8C..opt_off + 0x90].try_into().ok()?) as usize;
        let sec_table = opt_off + opt_size;

        let mut text: Option<(&'a [u8], u32)> = None;
        let mut rdata: Option<(&'a [u8], u32)> = None;
        let mut pdata: Option<&'a [u8]> = None;

        for i in 0..num_sec {
            let sh = sec_table + i * 40;
            if sh + 40 > bytes.len() {
                break;
            }
            let name = &bytes[sh..sh + 8];
            let vsz = u32::from_le_bytes(bytes[sh + 8..sh + 12].try_into().ok()?) as usize;
            let vrva = u32::from_le_bytes(bytes[sh + 12..sh + 16].try_into().ok()?);
            let rsz = u32::from_le_bytes(bytes[sh + 16..sh + 20].try_into().ok()?) as usize;
            let rptr = u32::from_le_bytes(bytes[sh + 20..sh + 24].try_into().ok()?) as usize;
            let len = vsz.min(rsz);
            if rptr + len > bytes.len() {
                continue;
            }
            let slice = &bytes[rptr..rptr + len];
            if exc_rva >= vrva && (exc_rva - vrva) as usize + exc_sz <= slice.len() && exc_sz >= 12 {
                let off = (exc_rva - vrva) as usize;
                pdata = Some(&slice[off..off + exc_sz]);
            }
            if name.starts_with(b".text\0") && text.is_none() {
                text = Some((slice, vrva));
            } else if name.starts_with(b".rdata\0") && rdata.is_none() {
                rdata = Some((slice, vrva));
            } else if name.starts_with(b".pdata\0") && pdata.is_none() {
                pdata = Some(slice);
            }
        }

        let (text, text_rva) = text?;
        let (rdata, rdata_rva) = rdata?;
        let pdata = pdata?;
        Some(PeView {
            image_base,
            text,
            text_rva,
            rdata,
            rdata_rva,
            pdata,
        })
    }

    #[inline]
    pub fn text_slice(&self, rva: u32, len: usize) -> Option<&'a [u8]> {
        let off = rva.checked_sub(self.text_rva)? as usize;
        self.text.get(off..off.checked_add(len)?)
    }

    #[inline]
    pub fn rdata_slice(&self, rva: u32, len: usize) -> Option<&'a [u8]> {
        let off = rva.checked_sub(self.rdata_rva)? as usize;
        self.rdata.get(off..off.checked_add(len)?)
    }

    #[inline]
    pub fn is_text_rva(&self, rva: u32) -> bool {
        rva >= self.text_rva && ((rva - self.text_rva) as usize) < self.text.len()
    }

    pub fn enclosing_function(&self, rva: u32) -> Option<(u32, u32)> {
        let count = self.pdata.len() / 12;
        if count == 0 {
            return None;
        }
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let b = u32::from_le_bytes(self.pdata[mid * 12..mid * 12 + 4].try_into().ok()?);
            if b <= rva {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == 0 {
            return None;
        }
        let idx = lo - 1;
        let b = u32::from_le_bytes(self.pdata[idx * 12..idx * 12 + 4].try_into().ok()?);
        let e = u32::from_le_bytes(self.pdata[idx * 12 + 4..idx * 12 + 8].try_into().ok()?);
        if b <= rva && rva < e {
            Some((b, e))
        } else {
            None
        }
    }
}

fn find_all_subslice(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    if needle.is_empty() || needle.len() > haystack.len() {
        return out;
    }
    let first = needle[0];
    let mut i = 0usize;
    let end = haystack.len() - needle.len();
    while i <= end {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            out.push(i);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// Single-pass `.text` scan for RIP-relative `LEA reg, [rip + disp32]` to any target RVA.
fn find_lea_xrefs(pe: &PeView, targets: &[u32]) -> Vec<(u32, u32)> {
    let text = pe.text;
    let text_rva = pe.text_rva;
    let mut hits = Vec::new();
    let len = text.len().saturating_sub(7);
    let mut i = 0usize;
    while i < len {
        let b0 = text[i];
        if (b0 == 0x48 || b0 == 0x4C) && text[i + 1] == 0x8D && (text[i + 2] & 0xC7) == 0x05 {
            let disp = i32::from_le_bytes([text[i + 3], text[i + 4], text[i + 5], text[i + 6]]);
            let next_rva = text_rva.wrapping_add((i + 7) as u32);
            let target = next_rva.wrapping_add(disp as u32);
            for &t in targets {
                if target == t {
                    hits.push((text_rva + i as u32, t));
                }
            }
            i += 7;
        } else {
            i += 1;
        }
    }
    hits
}

fn find_first_call(pe: &PeView, start_rva: u32, max_scan: usize) -> Option<(u32, u32)> {
    let code = pe.text_slice(start_rva, max_scan)?;
    for i in 0..code.len().saturating_sub(5) {
        if code[i] == 0xE8 {
            let rel = i32::from_le_bytes([code[i + 1], code[i + 2], code[i + 3], code[i + 4]]);
            let call_rva = start_rva + i as u32;
            let dst = call_rva.wrapping_add(5).wrapping_add(rel as u32);
            if pe.is_text_rva(dst) {
                return Some((call_rva, dst));
            }
        }
    }
    None
}

fn find_all_calls(pe: &PeView, start_rva: u32, max_scan: usize) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let Some(code) = pe.text_slice(start_rva, max_scan) else {
        return out;
    };
    for i in 0..code.len().saturating_sub(5) {
        if code[i] == 0xE8 {
            let rel = i32::from_le_bytes([code[i + 1], code[i + 2], code[i + 3], code[i + 4]]);
            let call_rva = start_rva + i as u32;
            let dst = call_rva.wrapping_add(5).wrapping_add(rel as u32);
            if pe.is_text_rva(dst) {
                out.push((call_rva, dst));
            }
        }
    }
    out
}

fn find_first_jmp(pe: &PeView, start_rva: u32, max_scan: usize) -> Option<u32> {
    let code = pe.text_slice(start_rva, max_scan)?;
    for i in 0..code.len().saturating_sub(5) {
        if code[i] == 0xE9 {
            let rel = i32::from_le_bytes([code[i + 1], code[i + 2], code[i + 3], code[i + 4]]);
            let dst = (start_rva + i as u32)
                .wrapping_add(5)
                .wrapping_add(rel as u32);
            if pe.is_text_rva(dst) {
                return Some(dst);
            }
        }
    }
    None
}

/// Run the live structural Auto-Offset Finder on a `PeView` with ZERO hardcoded RVAs.
pub fn auto_find_offsets(pe: &PeView, version: &str) -> Result<SettingsOffsets, String> {
    let t0 = std::time::Instant::now();

    // -------------------------------------------------------------------------
    // 1. Locate User Settings Category Table candidates in `.rdata`
    // -------------------------------------------------------------------------
    let user_key = b"USER_SETTINGS_USER_SECTION";
    let staff_key = b"USER_SETTINGS_STAFF_ONLY_SECTION";
    let user_vas: Vec<u64> = find_all_subslice(pe.rdata, user_key)
        .into_iter()
        .map(|off| pe.image_base + (pe.rdata_rva + off as u32) as u64)
        .collect();
    let staff_vas: Vec<u64> = find_all_subslice(pe.rdata, staff_key)
        .into_iter()
        .map(|off| pe.image_base + (pe.rdata_rva + off as u32) as u64)
        .collect();
    if user_vas.is_empty() || staff_vas.is_empty() {
        return Err("Missing USER_SETTINGS_*_SECTION strings in .rdata".into());
    }

    let mut cat_candidates: Vec<(u32, u32, u8, Vec<u8>)> = Vec::new();
    let rdata = pe.rdata;
    let mut off = 0usize;
    while off + 0x180 <= rdata.len() {
        let ptr0 = u64::from_le_bytes(rdata[off + 8..off + 16].try_into().unwrap());
        let len0 = u64::from_le_bytes(rdata[off + 16..off + 24].try_into().unwrap());
        if len0 == user_key.len() as u64 && user_vas.contains(&ptr0) {
            for k in 1usize..8 {
                let eoff = off + k * 0x40;
                if eoff + 0x40 > rdata.len() {
                    break;
                }
                let ptr_k = u64::from_le_bytes(rdata[eoff + 8..eoff + 16].try_into().unwrap());
                let len_k = u64::from_le_bytes(rdata[eoff + 16..eoff + 24].try_into().unwrap());
                if len_k == staff_key.len() as u64 && staff_vas.contains(&ptr_k) {
                    let tbl_rva = pe.rdata_rva + off as u32;
                    let mut sec_id = 0x17u8;
                    let mut sec_list = vec![0x17u8];
                    let secs_ptr =
                        u64::from_le_bytes(rdata[eoff + 0x30..eoff + 0x38].try_into().unwrap());
                    let secs_len =
                        u64::from_le_bytes(rdata[eoff + 0x38..eoff + 0x40].try_into().unwrap());
                    if secs_ptr > pe.image_base && secs_len > 0 && secs_len <= 16 {
                        let secs_rva = (secs_ptr - pe.image_base) as u32;
                        if let Some(sec_bytes) = pe.rdata_slice(secs_rva, secs_len as usize) {
                            sec_id = sec_bytes[sec_bytes.len() - 1];
                            sec_list = sec_bytes.to_vec();
                        }
                    }
                    cat_candidates.push((tbl_rva, k as u32, sec_id, sec_list));
                    break;
                }
            }
        }
        off += 8;
    }
    if cat_candidates.is_empty() {
        return Err("Failed to locate 64-byte Settings Category Table in .rdata".into());
    }

    // -------------------------------------------------------------------------
    // 2. Collect ALL `.rdata` anchors for ONE single-pass `.text` LEA scan (~280ms total!)
    //    - Category table candidates
    //    - "phoenix.rs" PanicLocations (for native GPUI Div / ManaText / ManaButton builders)
    //    - "settings-close" (for rgba_to_hsla)
    // -------------------------------------------------------------------------
    let settings_close_rvas: Vec<u32> = find_all_subslice(pe.rdata, b"settings-close")
        .into_iter()
        .map(|o| pe.rdata_rva + o as u32)
        .collect();

    // Find PanicLocations pointing to `...nav\settings\user\phoenix.rs`
    // Walk back to the start of the path string (prefix-independent across Stable/Canary/Beta).
    let mut phoenix_loc_rvas: Vec<u32> = Vec::new();
    for pos in find_all_subslice(pe.rdata, b"nav\\settings\\user\\phoenix.rs") {
        let mut st = pos;
        let min_st = pos.saturating_sub(200);
        while st > min_st {
            let b = pe.rdata[st - 1];
            if b < 0x20 || b >= 0x7F {
                break;
            }
            st -= 1;
        }
        // Also strip any leading non-path chars if another ASCII string was packed right before it
        let slice = &pe.rdata[st..pos];
        let start = slice
            .windows(9)
            .rposition(|w| w == b"external/")
            .map(|r| st + r)
            .or_else(|| {
                slice
                    .windows(8)
                    .rposition(|w| w == b"desktop/")
                    .map(|r| st + r)
            })
            .unwrap_or(st);
        let path_va = pe.image_base + (pe.rdata_rva + start as u32) as u64;
        let pat = path_va.to_le_bytes();
        for lp in find_all_subslice(pe.rdata, &pat) {
            phoenix_loc_rvas.push(pe.rdata_rva + lp as u32);
            if phoenix_loc_rvas.len() >= 48 {
                break;
            }
        }
    }

    let mut targets =
        Vec::with_capacity(cat_candidates.len() + settings_close_rvas.len() + phoenix_loc_rvas.len());
    for (r, _, _, _) in &cat_candidates {
        targets.push(*r);
    }
    targets.extend_from_slice(&settings_close_rvas);
    targets.extend_from_slice(&phoenix_loc_rvas);

    let xrefs = find_lea_xrefs(pe, &targets);

    // -------------------------------------------------------------------------
    // 3. Resolve `host::sidebar::main`, `section_visible_pred`, `category_header_render`,
    //    `section_title`, `shared_string_from`, and `app_notify`!
    // -------------------------------------------------------------------------
    // Helper: validates whether `cand_rva` is `section_visible_pred(ctx, section_id_ptr)`
    // (`mov bl, [rdx]` = `8A 1A` and `test al, al; jz` = `84 C0 74` inside first 0x48 bytes).
    let looks_like_visible_pred = |rva: u32| -> bool {
        if let Some(code) = pe.text_slice(rva, 0x48) {
            code.windows(2).any(|w| w == [0x8A, 0x1A])
                && code.windows(3).any(|w| w == [0x84, 0xC0, 0x74])
        } else {
            false
        }
    };

    // Helper: validates whether `cand_rva` is `category_header_render(out, cat)`
    // (`cmp dword ptr [rdx], 1` = `83 3A 01` in first 0x28 bytes and discriminants 2 & 3 in 0x80 bytes).
    let looks_like_category_header_render = |rva: u32| -> bool {
        if let Some(code) = pe.text_slice(rva, 0x80) {
            let has_cmp_tag = code[..0x28.min(code.len())]
                .windows(3)
                .any(|w| w == [0x83, 0x3A, 0x01]);
            let has_disc_3 = code.windows(5).any(|w| w == [0xB8, 0x03, 0x00, 0x00, 0x00]);
            let has_disc_2 = code.windows(5).any(|w| w == [0xB8, 0x02, 0x00, 0x00, 0x00]);
            has_cmp_tag && has_disc_3 && has_disc_2
        } else {
            false
        }
    };

    // Helper: traces `lea1 -> collect -> (optional Filter::next) -> section_visible_pred`
    // Handles both non-inlined `Filter::next` (Beta / Stable 101321) and inlined `Filter::next`
    // (Canary 101441+), returning `Some((collect_call_rva, pred_rva))` only for `host::sidebar::main`.
    let resolve_pred_from_lea1 = |lea1: u32| -> Option<(u32, u32)> {
        let (collect_call_rva, collect_rva) = find_first_call(pe, lea1 + 7, 0xE0)?;
        let (_, first_in_collect) = find_first_call(pe, collect_rva, 0x80)?;
        // Case A (Canary 2.0.101441+): `Filter::next` was inlined into `collect`, so 1st call IS pred
        if looks_like_visible_pred(first_in_collect) {
            return Some((collect_call_rva, first_in_collect));
        }
        // Case B (Stable / Beta): `collect` calls `Filter::next` (maybe via tail jmp), which calls pred
        let filter_next_rva = find_first_jmp(pe, first_in_collect, 0x20).unwrap_or(first_in_collect);
        if let Some((_, pred)) = find_first_call(pe, filter_next_rva, 0x60) {
            if looks_like_visible_pred(pred) {
                return Some((collect_call_rva, pred));
            }
        }
        None
    };

    let mut category_table_rva = 0u32;
    let mut staff_category_index = 4u32;
    let mut injected_section_id = 0x17u8;
    let mut staff_sec_ids: Vec<u8> = Vec::new();
    let mut lea1_rva = 0u32;
    let mut header_anchor_rva = 0u32;
    let mut section_visible_pred_rva = 0u32;
    let mut category_header_render_rva = 0u32;
    let mut other_cat_leas: Vec<u32> = Vec::new();

    // Pass 1 (Classic 2-LEA layout — Beta / Stable / PTB):
    // LLVM emits a second `LEA` of the category table 0x40..=0x260 bytes after `lea1`, right before
    // `category_header_render`.
    for (cand_rva, cand_staff_idx, cand_sec_id, cand_sec_list) in &cat_candidates {
        let cat_leas: Vec<u32> = xrefs
            .iter()
            .filter(|&&(_, t)| t == *cand_rva)
            .map(|&(r, _)| r)
            .collect();
        for w in cat_leas.windows(2) {
            let diff = w[1].saturating_sub(w[0]);
            if (0x40..=0x260).contains(&diff) {
                if let Some((_, pred_rva)) = resolve_pred_from_lea1(w[0]) {
                    if let Some((_, hdr_rva)) = find_first_call(pe, w[1] + 7, 0x40) {
                        category_table_rva = *cand_rva;
                        staff_category_index = *cand_staff_idx;
                        injected_section_id = *cand_sec_id;
                        staff_sec_ids = cand_sec_list.clone();
                        lea1_rva = w[0];
                        header_anchor_rva = w[1];
                        section_visible_pred_rva = pred_rva;
                        category_header_render_rva = hdr_rva;
                        other_cat_leas = cat_leas
                            .iter()
                            .copied()
                            .filter(|&x| x != w[0] && x != w[1])
                            .collect();
                        break;
                    }
                }
            }
        }
        if lea1_rva != 0 {
            break;
        }
    }

    // Pass 2 (Hoisted 1-LEA layout — Canary 2.0.101917+):
    // LLVM keeps the category table base in a callee-saved register (e.g. `r14`) across the loop
    // body instead of re-emitting a second `LEA` before `category_header_render`. Locate `lea1`
    // via `collect -> section_visible_pred`, then find `category_header_render` right after `collect`.
    if lea1_rva == 0 {
        for (cand_rva, cand_staff_idx, cand_sec_id, cand_sec_list) in &cat_candidates {
            let cat_leas: Vec<u32> = xrefs
                .iter()
                .filter(|&&(_, t)| t == *cand_rva)
                .map(|&(r, _)| r)
                .collect();
            for &lea1 in &cat_leas {
                if let Some((collect_call_rva, pred_rva)) = resolve_pred_from_lea1(lea1) {
                    if let Some(&(hdr_call_rva, hdr_rva)) =
                        find_all_calls(pe, collect_call_rva + 5, 0x200)
                            .iter()
                            .find(|&&(_, dst)| looks_like_category_header_render(dst))
                    {
                        category_table_rva = *cand_rva;
                        staff_category_index = *cand_staff_idx;
                        injected_section_id = *cand_sec_id;
                        staff_sec_ids = cand_sec_list.clone();
                        lea1_rva = lea1;
                        header_anchor_rva = hdr_call_rva;
                        section_visible_pred_rva = pred_rva;
                        category_header_render_rva = hdr_rva;
                        other_cat_leas = cat_leas.iter().copied().filter(|&x| x != lea1).collect();
                        break;
                    }
                }
            }
            if lea1_rva != 0 {
                break;
            }
        }
    }

    if lea1_rva == 0 || section_visible_pred_rva == 0 || category_header_render_rva == 0 {
        return Err(
            "Failed to locate host::sidebar::main LEA / section_visible_pred / category_header_render"
                .into(),
        );
    }

    let (sidebar_main_rva, _) = pe
        .enclosing_function(lea1_rva)
        .ok_or_else(|| "Failed to resolve host::sidebar::main in .pdata".to_string())?;

    // SettingsSection::title + SharedString::from (widened window for Phoenix 2.0 + follows E9 case jumps)
    let mut section_title_rva = 0u32;
    let mut shared_string_from_rva = 0u32;
    for &(_, cand) in &find_all_calls(pe, header_anchor_rva + 0x40, 0x680) {
        if let Some(fn_bytes) = pe.text_slice(cand, 0x38) {
            if let Some(pos) = find_jump_table_lea_rcx(fn_bytes) {
                let disp = i32::from_le_bytes([
                    fn_bytes[pos + 3],
                    fn_bytes[pos + 4],
                    fn_bytes[pos + 5],
                    fn_bytes[pos + 6],
                ]);
                let jt_rva = cand
                    .wrapping_add((pos + 7) as u32)
                    .wrapping_add(disp as u32);
                for &sid in staff_sec_ids.iter().rev() {
                    if let Some(jt_entry) = pe.rdata_slice(jt_rva + (sid as u32) * 4, 4) {
                        let rel = i32::from_le_bytes(jt_entry.try_into().unwrap());
                        let case_rva = jt_rva.wrapping_add(rel as u32);
                        let ss_opt = find_first_call(pe, case_rva, 0x28).or_else(|| {
                            find_first_jmp(pe, case_rva, 0x20)
                                .and_then(|j| find_first_call(pe, j, 0x28))
                        });
                        if let Some((_, ss_from)) = ss_opt {
                            section_title_rva = cand;
                            shared_string_from_rva = ss_from;
                            break;
                        }
                    }
                }
                if section_title_rva != 0 {
                    break;
                }
            }
        }
    }
    if section_title_rva == 0 || shared_string_from_rva == 0 {
        return Err("Failed to resolve SettingsSection::title or SharedString::from".into());
    }

    // App::notify (from helper functions referencing category_table_rva, or sidebar_main)
    // Looks for a call whose target starts with `48 8B 01 8B 51 08 44 8B 41 0C 48 89 C1 E9 <rel32>`,
    // or (Canary 2.0.101441+, where that wrapper is inlined at the callsite) a direct call whose
    // target matches the `E9` destination of that thunk pattern anywhere in `.text`.
    let mut app_notify_rva = 0u32;
    const NOTIFY_THUNK_PAT: [u8; 14] = [
        0x48, 0x8B, 0x01, 0x8B, 0x51, 0x08, 0x44, 0x8B, 0x41, 0x0C, 0x48, 0x89, 0xC1, 0xE9,
    ];
    let mut notify_search_leas = other_cat_leas.clone();
    notify_search_leas.push(lea1_rva);
    let mut other_cat_callees: Vec<u32> = Vec::new();
    'notify_search: for other_lea in notify_search_leas {
        if let Some((fb, fe)) = pe.enclosing_function(other_lea) {
            for &(_, dst) in &find_all_calls(pe, fb, (fe - fb) as usize) {
                other_cat_callees.push(dst);
                if let Some(code) = pe.text_slice(dst, 20) {
                    if code.len() >= 18 && code[..14] == NOTIFY_THUNK_PAT {
                        let rel = i32::from_le_bytes([code[14], code[15], code[16], code[17]]);
                        let notify_rva = dst.wrapping_add(18).wrapping_add(rel as u32);
                        if pe.is_text_rva(notify_rva) {
                            app_notify_rva = notify_rva;
                            break 'notify_search;
                        }
                    }
                }
            }
        }
    }
    if app_notify_rva == 0 && !other_cat_callees.is_empty() {
        for pos in find_all_subslice(pe.text, &NOTIFY_THUNK_PAT) {
            if pos + 18 <= pe.text.len() {
                let rel = i32::from_le_bytes([
                    pe.text[pos + 14],
                    pe.text[pos + 15],
                    pe.text[pos + 16],
                    pe.text[pos + 17],
                ]);
                let notify_rva = pe
                    .text_rva
                    .wrapping_add((pos + 18) as u32)
                    .wrapping_add(rel as u32);
                if pe.is_text_rva(notify_rva) && other_cat_callees.contains(&notify_rva) {
                    app_notify_rva = notify_rva;
                    break;
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // 4. Resolve `host::section::main`, `section_id_offset`, `empty_any_element`,
    //    `gpui_div_rva`, `div_into_any_rva`, and a valid static `panic_location_rva`!
    //    Zero UI string dependency — locates `host::section::main` structurally via its
    //    `41 0F B6 87 <off:u32> 48 8D 0D <disp> 48 63 04 81 48 01 C8 FF E0` jump table switch!
    // -------------------------------------------------------------------------
    let mut section_main_rva = 0u32;
    let mut section_id_offset = 0x61fu32;
    let mut section_main_env_abi = false;
    let mut empty_any_element_rva = 0u32;
    let mut gpui_div_rva = 0u32;
    let mut div_into_any_rva = 0u32;
    let mut div_into_any_thunk = 0u32;
    let mut panic_location_rva = phoenix_loc_rvas.first().copied().unwrap_or(0);

    // Collect candidate `host::section::main` functions near `sidebar_main_rva` first, then full `.text`
    let search_ranges: [(usize, usize); 2] = {
        let sb_off = sidebar_main_rva.saturating_sub(pe.text_rva) as usize;
        let lo = sb_off.saturating_sub(0x20_0000);
        let hi = (sb_off + 0x20_0000).min(pe.text.len());
        [(lo, hi), (0, pe.text.len())]
    };

    'sec_search: for (r_lo, r_hi) in search_ranges {
        let slice = &pe.text[r_lo..r_hi];
        let mut idx = 0usize;
        while idx + 24 <= slice.len() {
            // Beta (18B): `41 0F B6 <80..87> <off:u32> ... FF E0` (FF E0 at +16)
            // Beta (18B): `41 0F B6 <80..87> <off:u32> ... FF E0` (FF E0 at +16)
            // 2.0  (24B): `41 0F B6 <80..87> <off:u32> 48 8D 0D <disp> 48 63 04 81 48 01 C8 FF E0` (FF E0 at +22)
            // 2.0 Canary 101784+ (23B): `0F B6 <80..87> <off:u32> 48 8D 0D <disp> 48 63 04 81 48 01 C8 FF E0` (no REX, FF E0 at +21)
            let (jt_len, off_pos) = if slice[idx] == 0x41
                && slice[idx + 1] == 0x0F
                && slice[idx + 2] == 0xB6
                && (slice[idx + 3] & 0xF8) == 0x80
            {
                if slice[idx + 22] == 0xFF && slice[idx + 23] == 0xE0 {
                    (24usize, 4usize)
                } else if slice[idx + 16] == 0xFF && slice[idx + 17] == 0xE0 {
                    (18usize, 4usize)
                } else {
                    (0usize, 0usize)
                }
            } else if slice[idx] == 0x0F
                && slice[idx + 1] == 0xB6
                && (slice[idx + 2] & 0xF8) == 0x80
                && slice[idx + 2] != 0x84 // exclude SIB byte (esp)
                && (idx == 0 || (slice[idx - 1] & 0xF0) != 0x40)
            {
                if slice[idx + 21] == 0xFF && slice[idx + 22] == 0xE0 {
                    (23usize, 3usize)
                } else if slice[idx + 15] == 0xFF && slice[idx + 16] == 0xE0 {
                    (17usize, 3usize)
                } else {
                    (0usize, 0usize)
                }
            } else {
                (0usize, 0usize)
            };

            if jt_len != 0 {
                let off_val = u32::from_le_bytes([
                    slice[idx + off_pos],
                    slice[idx + off_pos + 1],
                    slice[idx + off_pos + 2],
                    slice[idx + off_pos + 3],
                ]);
                if (0x200..=0x2000).contains(&off_val) {
                    let hit_rva = pe.text_rva + (r_lo + idx) as u32;
                    if let Some((fn_start, fn_end)) = pe.enclosing_function(hit_rva) {
                        let fn_len = (fn_end - fn_start) as usize;
                        if fn_len >= 0x180 {
                            if let Some(body) = pe.text_slice(fn_start, fn_len) {
                                // Find the LAST jump-table switch on `off_val` inside this function
                                let mut jt_end_off = (hit_rva - fn_start) as usize + jt_len;
                                for j in 0..body.len().saturating_sub(24) {
                                    if body[j] == 0x41
                                        && body[j + 1] == 0x0F
                                        && body[j + 2] == 0xB6
                                        && (body[j + 3] & 0xF8) == 0x80
                                    {
                                        let ov = u32::from_le_bytes([
                                            body[j + 4],
                                            body[j + 5],
                                            body[j + 6],
                                            body[j + 7],
                                        ]);
                                        if ov == off_val {
                                            if body[j + 22] == 0xFF && body[j + 23] == 0xE0 {
                                                jt_end_off = j + 24;
                                            } else if body[j + 16] == 0xFF && body[j + 17] == 0xE0 {
                                                jt_end_off = j + 18;
                                            }
                                        }
                                    } else if body[j] == 0x0F
                                        && body[j + 1] == 0xB6
                                        && (body[j + 2] & 0xF8) == 0x80
                                        && body[j + 2] != 0x84
                                        && (j == 0 || (body[j - 1] & 0xF0) != 0x40)
                                    {
                                        let ov = u32::from_le_bytes([
                                            body[j + 3],
                                            body[j + 4],
                                            body[j + 5],
                                            body[j + 6],
                                        ]);
                                        if ov == off_val {
                                            if body[j + 21] == 0xFF && body[j + 22] == 0xE0 {
                                                jt_end_off = j + 23;
                                            } else if body[j + 15] == 0xFF && body[j + 16] == 0xE0 {
                                                jt_end_off = j + 17;
                                            }
                                        }
                                    }
                                }

                                let c0_rva = fn_start + jt_end_off as u32;
                                let calls = find_all_calls(pe, c0_rva, 0x70);
                                let mut cand_empty = 0u32;
                                let mut cand_div = 0u32;
                                let mut cand_into = 0u32;
                                let mut cand_into_thunk = 0u32;

                                // Beta pattern: `83 F8 02 ... E8 <Empty::into_any_element thunk>`
                                for j in 0..body.len().saturating_sub(4) {
                                    if body[j] == 0x83 && body[j + 1] == 0xF8 && body[j + 2] == 0x02
                                    {
                                        if let Some((_, ef)) =
                                            find_first_call(pe, fn_start + j as u32 + 3, 0x38)
                                        {
                                            if pe
                                                .text_slice(ef, 5)
                                                .map(|b| b[0] == 0xE9)
                                                .unwrap_or(false)
                                            {
                                                cand_empty = ef;
                                                break;
                                            }
                                        }
                                    }
                                }

                                // Inspect calls immediately after `FF E0` (case 0):
                                // - Beta:  [gpui::div, Div::into_any_element(E9 thunk)]
                                // - 2.0:   [Empty::into_any_element(E9 thunk), Div::child, Div::into_any_element(E9 thunk)]
                                if calls.len() >= 2 {
                                    let first_is_jmp = pe
                                        .text_slice(calls[0].1, 5)
                                        .map(|b| b[0] == 0xE9)
                                        .unwrap_or(false);
                                    if first_is_jmp {
                                        if cand_empty == 0 {
                                            cand_empty = calls[0].1;
                                        }
                                        // Find the next E9 thunk after calls[0] -> Div::into_any_element
                                        for &(_, dst) in &calls[1..] {
                                            if dst != cand_empty {
                                                if let Some(real) = find_first_jmp(pe, dst, 8) {
                                                    cand_into_thunk = dst;
                                                    cand_into = real;
                                                }
                                            }
                                        }
                                        // Canary 2.0 101784+: case 0 only calls Empty::into_any + drop;
                                        // scan the full function body for the second distinct E9 thunk (Div::into_any).
                                        if cand_into == 0 {
                                            for &(_, dst) in &find_all_calls(pe, fn_start, fn_len) {
                                                if dst != cand_empty {
                                                    if let Some(real) = find_first_jmp(pe, dst, 8) {
                                                        cand_into_thunk = dst;
                                                        cand_into = real;
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                    } else {
                                        cand_div = calls[0].1;
                                        cand_into_thunk = calls[1].1;
                                        cand_into =
                                            find_first_jmp(pe, calls[1].1, 8).unwrap_or(calls[1].1);
                                        if let Some(c0_bytes) = pe.text_slice(c0_rva, 0x20) {
                                            for k in 0..c0_bytes.len().saturating_sub(7) {
                                                if c0_bytes[k] == 0x48
                                                    && c0_bytes[k + 1] == 0x8D
                                                    && c0_bytes[k + 2] == 0x15
                                                {
                                                    let disp = i32::from_le_bytes([
                                                        c0_bytes[k + 3],
                                                        c0_bytes[k + 4],
                                                        c0_bytes[k + 5],
                                                        c0_bytes[k + 6],
                                                    ]);
                                                    panic_location_rva = (c0_rva + k as u32 + 7)
                                                        .wrapping_add(disp as u32);
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }

                                if cand_empty != 0 && cand_into != 0 {
                                    section_main_rva = fn_start;
                                    section_id_offset = off_val;
                                    section_main_env_abi = detect_section_main_env_abi(body);
                                    empty_any_element_rva = cand_empty;
                                    gpui_div_rva = cand_div;
                                    div_into_any_rva = cand_into;
                                    div_into_any_thunk = cand_into_thunk;
                                    break 'sec_search;
                                }
                            }
                        }
                    }
                }
            }
            idx += 1;
        }
    }
    if section_main_rva == 0 || empty_any_element_rva == 0 || div_into_any_rva == 0 {
        return Err("Failed to resolve host::section::main / Empty / Div::into_any".into());
    }

    // -------------------------------------------------------------------------
    // 5. Resolve native GPUI & Mana UI builders from `phoenix.rs` functions:
    //    - `gpui_div_rva` (if not already found from section_main case 0)
    //    - `div_style_rva` (optional; gpui.rs also has an inline fallback)
    //    - `div_push_any_rva`
    //    - `mana_text_new_rva` & `div_child_mana_text_rva`
    //    - `mana_button_new_rva`, `div_child_mana_button_rva`, and auto-extracted ManaButton field offsets
    // -------------------------------------------------------------------------
    let mut div_style_rva = 0u32;
    let mut div_push_any_rva = 0u32;
    let mut mana_text_new_rva = 0u32;
    let mut div_child_mana_text_rva = 0u32;
    let mut mana_button_new_rva = 0u32;
    let mut div_child_mana_button_rva = 0u32;
    let mut mana_button_variant_off = 0x323u32;
    let mut mana_button_size_off = 0x31du32;
    let mut mana_button_on_click_off = 0x298u32;

    let mut phoenix_funcs: Vec<(u32, u32)> = Vec::new();
    // Collect `(cand_rva, first_loc_tgt, count)` for every `lea rdx, [rip + phoenix_loc]; ...; call <cand>`.
    // On Phoenix 2.0.101989+/102020+, `RefCell::borrow_mut` is also `#[track_caller]` with a
    // `phoenix.rs` location and can appear earlier in `.text` than `gpui::div()` (~4 calls vs ~19).
    let mut div_cands: Vec<(u32, u32, u32)> = Vec::new();
    for &(lea_rva, tgt) in &xrefs {
        if phoenix_loc_rvas.contains(&tgt) {
            if let Some(f) = pe.enclosing_function(lea_rva) {
                if !phoenix_funcs.contains(&f) {
                    phoenix_funcs.push(f);
                }
            }
            if gpui_div_rva == 0 {
                if let Some(b) = pe.text_slice(lea_rva, 3) {
                    if b == [0x48, 0x8D, 0x15] {
                        if let Some((_, div_cand)) = find_first_call(pe, lea_rva + 7, 16) {
                            if !pe
                                .text_slice(div_cand, 5)
                                .map(|x| x[0] == 0xE9)
                                .unwrap_or(false)
                            {
                                if let Some(entry) =
                                    div_cands.iter_mut().find(|e| e.0 == div_cand)
                                {
                                    entry.2 += 1;
                                } else {
                                    div_cands.push((div_cand, tgt, 1));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if gpui_div_rva == 0 && !div_cands.is_empty() {
        div_cands.sort_by(|a, b| b.2.cmp(&a.2));
        if let Some(&(cand, loc, _)) = div_cands
            .iter()
            .find(|&&(c, _, _)| is_gpui_div_fn(pe, c))
            .or_else(|| div_cands.first())
        {
            gpui_div_rva = cand;
            panic_location_rva = loc;
        }
    }

    for &(fb, fe) in &phoenix_funcs {
        let flen = (fe - fb) as usize;
        let Some(code) = pe.text_slice(fb, flen) else {
            continue;
        };
        let calls = find_all_calls(pe, fb, flen);

        // Identify the ~660-byte Phoenix row builder (copies ManaButton: 0x328 on Beta, 0x330 on 2.0)
        // Supports both `mov ecx, sz; rep movsb` (`B9 <sz>`) and `mov r8d, sz; call memcpy` (`41 B8 <sz>`).
        let mut btn_copy_positions: Vec<usize> = Vec::new();
        for p in 0..code.len().saturating_sub(6) {
            let sz_opt = if code[p] == 0xB9 {
                Some(u32::from_le_bytes([
                    code[p + 1],
                    code[p + 2],
                    code[p + 3],
                    code[p + 4],
                ]))
            } else if code[p] == 0x41 && code[p + 1] == 0xB8 {
                Some(u32::from_le_bytes([
                    code[p + 2],
                    code[p + 3],
                    code[p + 4],
                    code[p + 5],
                ]))
            } else {
                None
            };
            if let Some(sz) = sz_opt {
                if (0x320..=0x360).contains(&sz) && (sz % 8 == 0) {
                    btn_copy_positions.push(p);
                }
            }
        }

        if !btn_copy_positions.is_empty() && flen < 900 {
            for &(_, dst) in &calls {
                // Div::child::<Div> calls `div_into_any` then `div_push_any` (or `add rcx, 0x40; jmp div_push_any`)
                if div_push_any_rva == 0 {
                    let sub = find_all_calls(pe, dst, 0x60);
                    if sub.len() >= 2
                        && (sub[0].1 == div_into_any_rva
                            || sub[0].1 == div_into_any_thunk
                            || find_first_jmp(pe, sub[0].1, 8) == Some(div_into_any_rva))
                    {
                        let push_cand = sub[1].1;
                        if let Some(pb) = pe.text_slice(push_cand, 9) {
                            if pb[0..5] == [0x48, 0x83, 0xC1, 0x40, 0xE9] {
                                let rel = i32::from_le_bytes([pb[5], pb[6], pb[7], pb[8]]);
                                let real_push = push_cand.wrapping_add(9).wrapping_add(rel as u32);
                                if pe.is_text_rva(real_push) {
                                    div_push_any_rva = real_push;
                                }
                            } else {
                                div_push_any_rva = push_cand;
                            }
                        }
                    }
                }
                // Div::style getter is called inside Div::gap / Div::flex_1 / Div::items_center
                if div_style_rva == 0 {
                    if let Some((_, st_cand)) = find_first_call(pe, dst, 0x48) {
                        if let Some(sb) = pe.text_slice(st_cand, 0x24) {
                            if !find_all_subslice(sb, &[0x48, 0x8B, 0x41, 0x08, 0x48, 0x8B, 0x80])
                                .is_empty()
                            {
                                div_style_rva = st_cand;
                            }
                        }
                    }
                }
                // Title+Desc helper contains `66 BA 13 00 E8 <mana_text_new>` followed by `E8 <div_child_mana_text>`
                if mana_text_new_rva == 0 {
                    if let Some((tb, te)) = pe.enclosing_function(dst) {
                        let tlen = (te - tb) as usize;
                        if (250..=900).contains(&tlen) {
                            if let Some(tbody) = pe.text_slice(tb, tlen) {
                                if let Some(p) =
                                    find_all_subslice(tbody, &[0x66, 0xBA, 0x13, 0x00, 0xE8])
                                        .into_iter()
                                        .next()
                                {
                                    let call_rva = tb + p as u32 + 4;
                                    let rel = i32::from_le_bytes(
                                        tbody[p + 5..p + 9].try_into().unwrap(),
                                    );
                                    let mt_new = call_rva.wrapping_add(5).wrapping_add(rel as u32);
                                    if pe.is_text_rva(mt_new) {
                                        mana_text_new_rva = mt_new;
                                        // On Beta/Stable 101321 the next call is `Div::child::<ManaText>`.
                                        // On Canary 101441+, `call memcpy` (`48 8B C1 4C 8D 15`) may appear
                                        // between `ManaText::new` and `Div::child::<ManaText>`.
                                        for &(_, cand_mt) in &find_all_calls(pe, call_rva + 5, 0x80) {
                                            let is_memcpy = pe
                                                .text_slice(cand_mt, 6)
                                                .map(|b| b == [0x48, 0x8B, 0xC1, 0x4C, 0x8D, 0x15])
                                                .unwrap_or(false);
                                            if is_memcpy {
                                                continue;
                                            }
                                            div_child_mana_text_rva = cand_mt;
                                            // Also recover `div_push_any_rva` from `Div::child::<ManaText>` if
                                            // `Div::child::<Div>` used a distinct `into_any` monomorphization:
                                            // its 2nd call is `add rcx, 0x40; jmp SmallVec::push` (`48 83 C1 40 E9`).
                                            if div_push_any_rva == 0 {
                                                let sub_mt = find_all_calls(pe, cand_mt, 0x70);
                                                for &(_, p_cand) in &sub_mt {
                                                    if let Some(pb) = pe.text_slice(p_cand, 9) {
                                                        if pb[0..5] == [0x48, 0x83, 0xC1, 0x40, 0xE9] {
                                                            let r = i32::from_le_bytes([
                                                                pb[5], pb[6], pb[7], pb[8],
                                                            ]);
                                                            let real_push = p_cand
                                                                .wrapping_add(9)
                                                                .wrapping_add(r as u32);
                                                            if pe.is_text_rva(real_push) {
                                                                div_push_any_rva = real_push;
                                                                break;
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // Right after `mov ecx/r8d, 0x328/0x330; (rep movsb | call memcpy)` is `call div_child_mana_button`
            // Verify target matches `Div::child::<ManaButton>`:
            //   Beta / Stable 101321: `48 8D 4A 40 4C 89 C2 E8` (`lea rcx, [rdx+0x40]`)
            //   Canary 101441+      : `48 8D 4B 40 48 89 FA E8` (`lea rcx, [rbx+0x40]`)
            if div_child_mana_button_rva == 0 {
                'btn_child_search: for &pos in &btn_copy_positions {
                    for &(_, btn_child) in &find_all_calls(pe, fb + pos as u32, 0x60) {
                        if let Some(bc) = pe.text_slice(btn_child, 0x70) {
                            let is_child_btn = bc.windows(8).any(|w| {
                                w[0] == 0x48
                                    && w[1] == 0x8D
                                    && (w[2] & 0xF8) == 0x48
                                    && w[3] == 0x40
                                    && w[7] == 0xE8
                            });
                            if is_child_btn {
                                div_child_mana_button_rva = btn_child;
                                break 'btn_child_search;
                            }
                        }
                    }
                }
            }
        }

        // Identify `ManaButton::new` across any phoenix.rs function and auto-extract
        // `variant_off`, `size_off`, and `on_click_off` directly from its instructions!
        if mana_button_new_rva == 0 && !btn_copy_positions.is_empty() {
            for &(_, dst) in &calls {
                if let Some(mb) = pe.text_slice(dst, 0x140) {
                    // Match:
                    //   Beta / Stable: `88 90 <v:u32> 88 88 <s:u32>` (`mov [rax+v], dl; mov [rax+s], cl`)
                    //   Canary 101441: `44 88 80 <v:u32> 88 88 <s:u32>` (`mov [rax+v], r8b; mov [rax+s], cl`)
                    for k in 0..mb.len().saturating_sub(13) {
                        let vs_opt = if mb[k] == 0x88
                            && mb[k + 1] == 0x90
                            && mb[k + 6] == 0x88
                            && mb[k + 7] == 0x88
                        {
                            Some((
                                u32::from_le_bytes([mb[k + 2], mb[k + 3], mb[k + 4], mb[k + 5]]),
                                u32::from_le_bytes([mb[k + 8], mb[k + 9], mb[k + 10], mb[k + 11]]),
                            ))
                        } else if mb[k] == 0x44
                            && mb[k + 1] == 0x88
                            && mb[k + 2] == 0x80
                            && mb[k + 7] == 0x88
                            && mb[k + 8] == 0x88
                        {
                            Some((
                                u32::from_le_bytes([mb[k + 3], mb[k + 4], mb[k + 5], mb[k + 6]]),
                                u32::from_le_bytes([mb[k + 9], mb[k + 10], mb[k + 11], mb[k + 12]]),
                            ))
                        } else {
                            None
                        };
                        if let Some((v_off, s_off)) = vs_opt {
                            if (0x300..=0x360).contains(&s_off) && (0x300..=0x360).contains(&v_off)
                            {
                                // Confirm `66 C7 80 <s_off+1:u32> 02 02` (`movw $0x202, [rax+s+1]`)
                                let mut w_pat = [0x66, 0xC7, 0x80, 0, 0, 0, 0, 0x02, 0x02];
                                w_pat[3..7].copy_from_slice(&(s_off + 1).to_le_bytes());
                                if !find_all_subslice(mb, &w_pat).is_empty() {
                                    mana_button_new_rva = dst;
                                    mana_button_variant_off = v_off;
                                    mana_button_size_off = s_off;
                                    // Extract `on_click` fat-ptr offset: 3rd zero-cleared qword in
                                    // the 4-field block:
                                    //   Beta / Stable: `48 83 A0 <off:u32> 00` (and qword ptr [rax+off], 0)
                                    //   Canary 101441: `4C 89 80 <off:u32>`    (mov qword ptr [rax+off], r8)
                                    let mut zero_offs: Vec<u32> = Vec::new();
                                    for z in 0..mb.len().saturating_sub(8) {
                                        let zo_opt = if mb[z] == 0x48
                                            && mb[z + 1] == 0x83
                                            && mb[z + 2] == 0xA0
                                            && mb[z + 7] == 0x00
                                        {
                                            Some(u32::from_le_bytes([
                                                mb[z + 3],
                                                mb[z + 4],
                                                mb[z + 5],
                                                mb[z + 6],
                                            ]))
                                        } else if mb[z] == 0x4C
                                            && mb[z + 1] == 0x89
                                            && mb[z + 2] == 0x80
                                        {
                                            Some(u32::from_le_bytes([
                                                mb[z + 3],
                                                mb[z + 4],
                                                mb[z + 5],
                                                mb[z + 6],
                                            ]))
                                        } else {
                                            None
                                        };
                                        if let Some(zo) = zo_opt {
                                            if (0x240..=0x310).contains(&zo)
                                                && !zero_offs.contains(&zo)
                                            {
                                                zero_offs.push(zo);
                                            }
                                        }
                                    }
                                    if zero_offs.len() >= 4 {
                                        mana_button_on_click_off = zero_offs[2];
                                    }
                                    break;
                                }
                            }
                        }
                    }
                    if mana_button_new_rva != 0 {
                        break;
                    }
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // 6. Resolve `rgba_to_hsla_rva` via `"settings-close"` function!
    // -------------------------------------------------------------------------
    let mut rgba_to_hsla_rva = 0u32;
    for &(lea_rva, tgt) in &xrefs {
        if settings_close_rvas.contains(&tgt) {
            if let Some((fb, fe)) = pe.enclosing_function(lea_rva) {
                for &(_, dst) in &find_all_calls(pe, fb, (fe - fb) as usize) {
                    // Look for Div::border_color(rgba) which writes `C7 80 <off:u32> 01 00 00 00` (off in 0x200..0x2c0)
                    if let Some(bc) = pe.text_slice(dst, 0x80) {
                        let has_tag1 = bc.windows(10).any(|w| {
                            w[0] == 0xC7
                                && w[1] == 0x80
                                && w[3] == 0x02
                                && w[4] == 0x00
                                && w[5] == 0x00
                                && w[6] == 0x01
                                && w[7] == 0x00
                                && w[8] == 0x00
                                && w[9] == 0x00
                        });
                        if has_tag1 {
                            let sub = find_all_calls(pe, dst, 0x48);
                            if sub.len() >= 2 {
                                rgba_to_hsla_rva = sub[1].1;
                                break;
                            }
                        }
                    }
                }
            }
            if rgba_to_hsla_rva != 0 {
                break;
            }
        }
    }

    // -------------------------------------------------------------------------
    // 7. Resolve `user_settings_drop_rva` (`Rc::drop_slow::<UserSettings>`)
    // -------------------------------------------------------------------------
    let mut user_settings_drop_rva = 0u32;
    let us_type = b"discord_desktop_app_api::nav::settings::user::view::UserSettings";
    for pos in find_all_subslice(pe.rdata, us_type) {
        let aligned = (pos + us_type.len() + 7) & !7;
        if aligned + 24 > pe.rdata.len() {
            continue;
        }
        let drop_va = u64::from_le_bytes(pe.rdata[aligned..aligned + 8].try_into().unwrap());
        let size_q = u64::from_le_bytes(pe.rdata[aligned + 8..aligned + 16].try_into().unwrap());
        let align_q = u64::from_le_bytes(pe.rdata[aligned + 16..aligned + 24].try_into().unwrap());
        if size_q == 8 && align_q == 8 && drop_va > pe.image_base {
            let thunk_rva = (drop_va - pe.image_base) as u32;
            if let Some(rc_drop) = find_first_jmp(pe, thunk_rva, 8) {
                if let Some(code) = pe.text_slice(rc_drop, 16) {
                    if code.len() >= 12
                        && code[0] == 0x48
                        && code[1] == 0x8B
                        && code[2] == 0x01
                        && code[3] == 0x48
                        && code[4] == 0xFF
                        && code[5] == 0x08
                        && code[6] == 0x0F
                        && code[7] == 0x84
                    {
                        let rel = i32::from_le_bytes([code[8], code[9], code[10], code[11]]);
                        let slow_rva = rc_drop.wrapping_add(12).wrapping_add(rel as u32);
                        if pe.is_text_rva(slow_rva) {
                            user_settings_drop_rva = slow_rva;
                            break;
                        }
                    }
                }
            }
        }
    }

    if gpui_div_rva == 0
        || div_push_any_rva == 0
        || mana_text_new_rva == 0
        || div_child_mana_text_rva == 0
        || mana_button_new_rva == 0
        || div_child_mana_button_rva == 0
        || rgba_to_hsla_rva == 0
        || app_notify_rva == 0
    {
        return Err(format!(
            "Partial GPUI resolution: gpui_div=0x{gpui_div_rva:x} div_style=0x{div_style_rva:x} \
             push_any=0x{div_push_any_rva:x} mana_text=0x{mana_text_new_rva:x} \
             child_mt=0x{div_child_mana_text_rva:x} mana_btn=0x{mana_button_new_rva:x} \
             child_btn=0x{div_child_mana_button_rva:x} rgba_hsla=0x{rgba_to_hsla_rva:x} \
             notify=0x{app_notify_rva:x}"
        ));
    }

    // Resolve `<SharedString as IntoElement>::into_any_element` near `div_into_any_rva` (`-0x600..+0x600`)
    // Unique signature: SharedString SSO tag check (`80 F9 FF 74 24 80 F9 19 72 1F`) inside a 0x120..=0x220B fn!
    let mut shared_string_into_any_rva = 0u32;
    if div_into_any_rva > pe.text_rva + 0x600 {
        const SS_SSO_PAT: [u8; 10] = [0x80, 0xF9, 0xFF, 0x74, 0x24, 0x80, 0xF9, 0x19, 0x72, 0x1F];
        let win_start = div_into_any_rva - 0x600;
        let win_len = 0xC00usize;
        if let Some(win) = pe.text_slice(win_start, win_len) {
            if let Some(pos) = win.windows(SS_SSO_PAT.len()).position(|w| w == SS_SSO_PAT) {
                let hit_rva = win_start + pos as u32;
                if let Some((fb, fe)) = pe.enclosing_function(hit_rva) {
                    let sz = fe - fb;
                    if fb != div_into_any_rva && (0x120..=0x220).contains(&sz) {
                        shared_string_into_any_rva = fb;
                    }
                }
            }
        }
    }

    // Auto-detect `StyleRefinement` field shift (`0x0` on Stable/Beta, `+0x18` on Canary 2.0 101441+)
    let mut style_shift = 0u32;
    {
        const PAD_PAT: [u8; 12] = [
            0x90, 0x66, 0x0F, 0x7E, 0xF1, 0x48, 0xC1, 0xE1, 0x20, 0x48, 0x89, 0x88,
        ];
        let mut idx = 0usize;
        while idx + 24 <= pe.text.len() {
            if pe.text[idx..idx + 12] == PAD_PAT && pe.text[idx + 16..idx + 19] == [0x48, 0x89, 0x88]
            {
                let off1 = u32::from_le_bytes([
                    pe.text[idx + 12],
                    pe.text[idx + 13],
                    pe.text[idx + 14],
                    pe.text[idx + 15],
                ]);
                let off2 = u32::from_le_bytes([
                    pe.text[idx + 19],
                    pe.text[idx + 20],
                    pe.text[idx + 21],
                    pe.text[idx + 22],
                ]);
                if off2 == off1 + 0x10 && (0x198..=0x220).contains(&off1) {
                    style_shift = off1 - 0x198;
                    break;
                }
            }
            idx += 1;
        }
    }

    // Resolve `UserSettings::try_redirect_section` (near `section_main` / `sidebar_main`,
    // unique `EB 02 B3 02` return-2 path) so clicking our 5 sidebar tabs never redirects to Account!
    let settings_lo = section_main_rva
        .min(if sidebar_main_rva != 0 { sidebar_main_rva } else { section_main_rva })
        .saturating_sub(0x8_0000)
        .max(pe.text_rva);
    let settings_hi = section_main_rva
        .max(sidebar_main_rva)
        .saturating_add(0x8_0000)
        .min(pe.text_rva + pe.text.len() as u32);
    let settings_win_len = settings_hi.saturating_sub(settings_lo) as usize;

    let mut try_redirect_section_rva = 0u32;
    if settings_win_len > 0x100 {
        if let Some(win) = pe.text_slice(settings_lo, settings_win_len) {
            const PAT_RET2: [u8; 4] = [0xEB, 0x02, 0xB3, 0x02];
            let mut pos = 0usize;
            while pos + PAT_RET2.len() <= win.len() {
                if let Some(rel) = win[pos..].windows(PAT_RET2.len()).position(|w| w == PAT_RET2) {
                    let hit_rva = settings_lo + (pos + rel) as u32;
                    if let Some((fb, fe)) = pe.enclosing_function(hit_rva) {
                        let sz = fe - fb;
                        if (0x100..=0x700).contains(&sz) {
                            try_redirect_section_rva = fb;
                            break;
                        }
                    }
                    pos += rel + PAT_RET2.len();
                } else {
                    break;
                }
            }
        }
    }

    // Resolve `UserSettings::sync_section_panel` (unique fn near `section_main` / `sidebar_main`
    // referencing `"experiments_panel"` in `.rdata`). Prevents `0x04`/`0x05`/`0x06` from emitting
    // `"sessions_panel"` / `"account_mfa_nested_panel"` / `"account_standing_panel"` redirects!
    let mut sync_section_panel_rva = 0u32;
    if let Some(exp_off) = pe
        .rdata
        .windows(b"experiments_panel".len())
        .position(|w| w == b"experiments_panel")
    {
        let exp_rva = pe.rdata_rva + exp_off as u32;
        if let Some(win) = pe.text_slice(settings_lo, settings_win_len) {
            for j in 0..win.len().saturating_sub(7) {
                if (win[j] == 0x48 || win[j] == 0x4C)
                    && win[j + 1] == 0x8D
                    && (win[j + 2] & 0xC7) == 5
                {
                    let disp = i32::from_le_bytes([win[j + 3], win[j + 4], win[j + 5], win[j + 6]]);
                    let tgt = (settings_lo + j as u32 + 7).wrapping_add(disp as u32);
                    if tgt == exp_rva {
                        if let Some((fb, _)) = pe.enclosing_function(settings_lo + j as u32) {
                            sync_section_panel_rva = fb;
                            break;
                        }
                    }
                }
            }
        }
    }

    // Resolve `UserSettings::panel_for_section` (Phoenix 2.0+ declarative panel builder).
    // Strategy 1: fast byte signature; Strategy 2: register-agnostic structural scan over `.pdata`
    // functions around the Settings crate (size 0x600..0x6000 taking `r8b` into a section jump table).
    let panel_for_section_rva = find_panel_for_section(pe, settings_lo, settings_win_len, section_main_rva);

    let v2_section_contains_key_rva = find_v2_section_contains_key(pe, section_main_rva).unwrap_or(0);

    // -------------------------------------------------------------------------
    // 11. Resolve `SettingsSection::canonical_section` and `SettingsSection::parent_section`:
    //     Both check `(section & 0x1c) == 4` (i.e. `0x04..=0x07`) and map them to `0x01` (Account).
    //     Patching `and cl, 0x1c; cmp cl, 4` -> `cmp cl, 7; nop; nop; nop` (with detour fallback
    //     in `lib.rs` if LLVM ever changes the codegen) stops Discord from highlighting Account in
    //     the sidebar, prefixing the header with "Account / ...", and redirecting our tabs.
    // -------------------------------------------------------------------------
    const CANONICAL_SECTION_PAT: [u8; 18] = [
        0x0F, 0xB6, 0xD1, // movzx edx, cl
        0x80, 0xE1, 0x1C, // and cl, 0x1c
        0x80, 0xF9, 0x04, // cmp cl, 4
        0xB8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1
        0x0F, 0x45, 0xC2, // cmovne eax, edx
        0xC3, // ret
    ];
    const PARENT_SECTION_PAT: [u8; 14] = [
        0x80, 0xE1, 0x1C, // and cl, 0x1c
        0x80, 0xF9, 0x04, // cmp cl, 4
        0x0F, 0x95, 0xC0, // setne al
        0xF6, 0xD8, // neg al
        0x0C, 0x01, // or al, 1
        0xC3, // ret
    ];
    let mut canonical_section_rva = find_all_subslice(pe.text, &CANONICAL_SECTION_PAT)
        .first()
        .map(|&off| pe.text_rva + off as u32)
        .unwrap_or(0);
    if canonical_section_rva == 0 {
        canonical_section_rva =
            find_canonical_section_from_sidebar(pe, sidebar_main_rva, section_id_offset)
                .unwrap_or(0);
    }
    let parent_section_rva = find_all_subslice(pe.text, &PARENT_SECTION_PAT)
        .first()
        .map(|&off| pe.text_rva + off as u32)
        .unwrap_or(0);

    Ok(SettingsOffsets {
        version: version.to_string(),
        source: OffsetSource::AutoFinder,
        category_table_rva,
        staff_category_index,
        injected_section_id,
        sidebar_main_rva,
        section_visible_pred_rva,
        category_header_render_rva,
        section_title_rva,
        shared_string_from_rva,
        section_main_rva,
        section_id_offset,
        section_main_env_abi,
        try_redirect_section_rva,
        sync_section_panel_rva,
        panel_for_section_rva,
        v2_section_contains_key_rva,
        canonical_section_rva,
        parent_section_rva,
        empty_any_element_rva,
        user_settings_drop_rva,
        gpui_div_rva,
        div_into_any_rva,
        shared_string_into_any_rva,
        div_push_any_rva,
        div_style_rva,
        style_shift,
        mana_text_new_rva,
        div_child_mana_text_rva,
        mana_button_new_rva,
        div_child_mana_button_rva,
        mana_button_variant_off,
        mana_button_size_off,
        mana_button_on_click_off,
        rgba_to_hsla_rva,
        app_notify_rva,
        panic_location_rva,
        scan_ms: t0.elapsed().as_millis() as u64,
    })
}

/// Detects Canary 2.0.102020+'s profiling-closure ABI for `host::section::main`:
/// `fn(out: *mut AnyElement, span_id: u32, env: *const [usize; 5])` where the prologue
/// saves `r8` (`env`) and unpacks `[env+0x00]..[env+0x20]` (`this`, `a3`, `a4`, `window`, `cx`).
fn detect_section_main_env_abi(body: &[u8]) -> bool {
    let hdr = &body[..body.len().min(0xE0)];
    // Check if the prologue unpacks 4 consecutive 8-byte fields (+0x08, +0x10, +0x18, +0x20) from the same base reg.
    for rm in 0u8..8 {
        if rm == 4 || rm == 5 {
            continue; // skip rsp/rbp stack frame loads
        }
        let has_off = |disp: u8| {
            hdr.windows(4).any(|w| {
                (w[0] == 0x48 || w[0] == 0x4C || w[0] == 0x49 || w[0] == 0x4D)
                    && w[1] == 0x8B
                    && (w[2] & 0xC7) == (0x40 | rm)
                    && w[3] == disp
            })
        };
        if has_off(0x08) && has_off(0x10) && has_off(0x18) && has_off(0x20) {
            return true;
        }
    }
    false
}

fn find_jump_table_lea_rcx(code: &[u8]) -> Option<usize> {
    for i in 0..code.len().saturating_sub(16) {
        if code[i] == 0x48
            && code[i + 1] == 0x8D
            && code[i + 2] == 0x0D
            && code[i + 7] == 0x48
            && code[i + 8] == 0x63
            && code[i + 9] == 0x04
            && code[i + 10] == 0x81
            && code[i + 11] == 0x48
            && code[i + 12] == 0x01
            && code[i + 13] == 0xC8
            && code[i + 14] == 0xFF
            && code[i + 15] == 0xE0
        {
            return Some(i);
        }
    }
    None
}

/// Verifies that `rva` is `gpui::div()` (allocates `Box<Interactivity>` with 8-byte alignment
/// and large stack frame) rather than a `#[track_caller]` `RefCell::borrow_mut` helper.
fn is_gpui_div_fn(pe: &PeView, rva: u32) -> bool {
    let Some(code) = pe.text_slice(rva, 0x140) else {
        return false;
    };
    if code.is_empty() || code[0] == 0xE9 {
        return false;
    }
    // Reject `RefCell::borrow_mut` (`cmp qword [rcx+disp8], 0` or `mov qword [rcx+disp8], -1` in prologue)
    let hdr = &code[..code.len().min(32)];
    let is_refcell_borrow = hdr.windows(5).any(|w| w[0] == 0x48 && w[1] == 0x83 && w[2] == 0x79 && w[4] == 0x00)
        || hdr.windows(8).any(|w| {
            w[0] == 0x48
                && w[1] == 0xC7
                && w[2] == 0x41
                && w[4] == 0xFF
                && w[5] == 0xFF
                && w[6] == 0xFF
                && w[7] == 0xFF
        });
    if is_refcell_borrow {
        return false;
    }
    // `gpui::div()` either allocates a large stack frame (`sub rsp, imm32 >= 0x200`)
    // or calls `__rust_alloc(sizeof(Interactivity), 8)` (`mov edx, 8` = `BA 08 00 00 00`).
    let has_large_frame = code[..code.len().min(24)].windows(7).any(|w| {
        w[0] == 0x48
            && w[1] == 0x81
            && w[2] == 0xEC
            && u32::from_le_bytes([w[3], w[4], w[5], w[6]]) >= 0x200
    });
    let has_align8_alloc = !find_all_subslice(code, &[0xBA, 0x08, 0x00, 0x00, 0x00]).is_empty();
    has_large_frame || has_align8_alloc
}

/// Resolves `UserSettings::panel_for_section` across Phoenix 2.0+ builds:
/// 1. Fast byte signature inside the Settings window (and fallback full `.text`).
/// 2. Register-agnostic structural `.pdata` scan: finds the unique large (`0x600..0x6000`)
///    section switch taking `r8b` (`section_id`) into a jump table (`48 63 04 .. FF E0`).
fn find_panel_for_section(
    pe: &PeView,
    settings_lo: u32,
    settings_win_len: usize,
    section_main_rva: u32,
) -> u32 {
    const PANEL_PAT: [u8; 21] = [
        0x41, 0x0F, 0xB6, 0xC0, // movzbl r8b, eax
        0x49, 0xC7, 0xC4, 0xFF, 0xFF, 0xFF, 0xFF, // mov r12, -1
        0x41, 0xBE, 0x20, 0x00, 0x00, 0x00, // mov r14d, 0x20
        0xFF, 0xC8, // dec eax
        0x83, 0xF8, // cmp eax, imm8
    ];
    if let Some(win) = pe.text_slice(settings_lo, settings_win_len) {
        if let Some(rel) = win.windows(PANEL_PAT.len()).position(|w| w == PANEL_PAT) {
            if let Some((fb, _)) = pe.enclosing_function(settings_lo + rel as u32) {
                return fb;
            }
        }
    }
    if let Some(pos) = find_all_subslice(pe.text, &PANEL_PAT).into_iter().next() {
        if let Some((fb, _)) = pe.enclosing_function(pe.text_rva + pos as u32) {
            return fb;
        }
    }

    // Structural fallback (completely independent of LLVM register assignment / Vec capacity).
    let scan_lo = section_main_rva.saturating_sub(0x40_0000).max(pe.text_rva);
    let scan_hi = section_main_rva.saturating_add(0x40_0000);
    for pass in 0..2 {
        let (lo, hi) = if pass == 0 {
            (scan_lo, scan_hi)
        } else {
            (pe.text_rva, pe.text_rva.saturating_add(0x60_0000))
        };
        let count = pe.pdata.len() / 12;
        for i in 0..count {
            let b = u32::from_le_bytes(pe.pdata[i * 12..i * 12 + 4].try_into().unwrap());
            if b < lo || b >= hi {
                continue;
            }
            let e = u32::from_le_bytes(pe.pdata[i * 12 + 4..i * 12 + 8].try_into().unwrap());
            let sz = e.saturating_sub(b);
            if !(0x600..=0x6000).contains(&sz) {
                continue;
            }
            let Some(hdr) = pe.text_slice(b, 0x90) else {
                continue;
            };
            let has_r8b = !find_all_subslice(hdr, &[0x41, 0x0F, 0xB6]).is_empty()
                || !find_all_subslice(hdr, &[0x45, 0x0F, 0xB6]).is_empty();
            let has_jt = !find_all_subslice(hdr, &[0x48, 0x63, 0x04]).is_empty()
                && !find_all_subslice(hdr, &[0xFF, 0xE0]).is_empty();
            let has_cmp = hdr
                .windows(3)
                .any(|w| w[0] == 0x83 && (0xF8..=0xFF).contains(&w[1]) && (0x18..=0x30).contains(&w[2]));
            if has_r8b && has_jt && has_cmp && crate::detour::can_hook_slice(hdr) {
                return b;
            }
        }
    }
    0
}

/// Structural fallback for `SettingsSection::canonical_section`: in `UserSettings::render`,
/// Discord reads `mov cl, [reg + section_id_offset]` and immediately calls `canonical_section(cl)`.
fn find_canonical_section_from_sidebar(
    pe: &PeView,
    sidebar_main_rva: u32,
    section_id_offset: u32,
) -> Option<u32> {
    let (sb, se) = pe.enclosing_function(sidebar_main_rva)?;
    let body = pe.text_slice(sb, (se - sb) as usize)?;
    let off_le = section_id_offset.to_le_bytes();
    for i in 0..body.len().saturating_sub(24) {
        // `mov cl, byte ptr [reg + disp32]` -> `8A (88..8F) <off_le>`
        if body[i] == 0x8A
            && (body[i + 1] & 0xF8) == 0x88
            && body[i + 2..i + 6] == off_le
        {
            if let Some((_, tgt)) = find_first_call(pe, sb + i as u32 + 6, 0x18) {
                if let Some((cb, ce)) = pe.enclosing_function(tgt) {
                    if cb == tgt && (ce - cb) <= 0x60 {
                        return Some(tgt);
                    }
                }
            }
        }
    }
    None
}

/// Semantic verifier for `hashbrown::HashMap<SettingsSection, Rc<dyn SectionRenderer>>::contains_key`:
/// checks H2 top-7-bit shift (`shr reg, 0x39`), SIMD `pcmpeqb` + `pmovmskb` + `bsf`,
/// 24-byte bucket stride (`add reg, -0x18`), and detour-hookable prologue.
pub(crate) fn is_swisstable_contains_key(pe: &PeView, rva: u32) -> bool {
    let Some(sub) = pe.text_slice(rva, 0x140) else {
        return false;
    };
    if sub.len() < 0x80 || sub[0] == 0xE9 || !crate::detour::can_hook_slice(sub) {
        return false;
    }
    let has_shr39 = sub
        .windows(3)
        .any(|w| w[0] == 0xC1 && (w[1] & 0xF8) == 0xE8 && w[2] == 0x39);
    let has_pcmpeqb = !find_all_subslice(sub, &[0x0F, 0x74]).is_empty();
    let has_pmovmskb = !find_all_subslice(sub, &[0x0F, 0xD7]).is_empty();
    let has_bsf = !find_all_subslice(sub, &[0x0F, 0xBC]).is_empty();
    let has_stride24 = sub
        .windows(3)
        .any(|w| w[0] == 0x83 && (w[1] & 0xF8) == 0xC0 && w[2] == 0xE8);
    has_shr39 && has_pcmpeqb && has_pmovmskb && has_bsf && has_stride24
}

/// Resolves `HashMap<SettingsSection, Rc<dyn SectionRenderer>>::contains_key` called by the
/// unified SettingsHost v2/legacy dispatcher in Phoenix 2.0.101989+.
///
/// Register-agnostic and vtable-slot-agnostic: locates any `Arc<dyn SettingsHost>` vtable
/// dispatch triad `(S, S-8, S-16)` (`0x20 <= S <= 0xA0`) immediately after
/// `call contains_key; [nop]; test al, al` and verifies the callee via `is_swisstable_contains_key`.
fn find_v2_section_contains_key(pe: &PeView, section_main_rva: u32) -> Option<u32> {
    let text_end = pe.text_rva + pe.text.len() as u32;
    let near_lo = section_main_rva.saturating_sub(0x40_0000).max(pe.text_rva);
    let near_hi = section_main_rva.saturating_add(0x40_0000).min(text_end);
    let wide_hi = pe.text_rva.saturating_add(0x80_0000).min(text_end);
    let ranges = [(near_lo, near_hi), (pe.text_rva, wide_hi)];

    for (r_lo, r_hi) in ranges {
        if r_hi <= r_lo + 0x120 {
            continue;
        }
        let Some(region) = pe.text_slice(r_lo, (r_hi - r_lo) as usize) else {
            continue;
        };
        for i in 0..region.len().saturating_sub(0x120) {
            // `mov r64, [r_vt + 0x10]` (Arc<dyn Trait> alignment field in vtable)
            let b0 = region[i];
            if (b0 & 0xF8) != 0x48 || region[i + 1] != 0x8B || region[i + 3] != 0x10 {
                continue;
            }
            let m1 = region[i + 2];
            if (m1 & 0xC0) != 0x40 || matches!(m1 & 7, 4 | 5) {
                continue;
            }
            let base_rm = m1 & 7;
            let rex_b = b0 & 1;

            // Followed within 4..12 bytes by `mov r64, [r_vt + S]` (`0x20 <= S <= 0xA0`, `S % 8 == 0`)
            for d in 4..12 {
                let c0 = region[i + d];
                if (c0 & 0xF9) != (0x48 | rex_b) || region[i + d + 1] != 0x8B {
                    continue;
                }
                let m2 = region[i + d + 2];
                let s = region[i + d + 3];
                if (m2 & 0xC7) != (0x40 | base_rm) || !(0x20..=0xA0).contains(&s) || (s & 7) != 0 {
                    continue;
                }
                let win_end = (i + d + 0x120).min(region.len());
                let win = &region[i + d + 4..win_end];
                let has_slot = |slot: u8| {
                    win.windows(4).any(|w| {
                        (w[0] & 0xF8) == 0x48
                            && w[1] == 0x8B
                            && (w[2] & 0xC0) == 0x40
                            && w[3] == slot
                    })
                };
                if !has_slot(s - 8) || !has_slot(s - 16) {
                    break;
                }
                let pre_start = i.saturating_sub(0x40);
                let pre = &region[pre_start..i];
                let mut last_call = None;
                for k in 0..pre.len().saturating_sub(7) {
                    if pre[k] == 0xE8
                        && ((pre[k + 5] == 0x90 && pre[k + 6] == 0x84 && pre[k + 7] == 0xC0)
                            || (pre[k + 5] == 0x84 && pre[k + 6] == 0xC0))
                    {
                        let call_rva = r_lo + (pre_start + k) as u32;
                        let rel = i32::from_le_bytes([
                            pre[k + 1],
                            pre[k + 2],
                            pre[k + 3],
                            pre[k + 4],
                        ]);
                        let tgt = (call_rva + 5).wrapping_add(rel as u32);
                        if pe.is_text_rva(tgt)
                            && pe
                                .enclosing_function(tgt)
                                .map(|(b, _)| b == tgt)
                                .unwrap_or(true)
                            && is_swisstable_contains_key(pe, tgt)
                        {
                            last_call = Some(tgt);
                        }
                    }
                }
                if let Some(tgt) = last_call {
                    return Some(tgt);
                }
                break;
            }
        }
    }
    None
}

pub fn validate_offsets(pe: &PeView, o: &SettingsOffsets) -> bool {
    if o.category_table_rva == 0
        || o.section_visible_pred_rva == 0
        || o.category_header_render_rva == 0
        || o.section_title_rva == 0
        || o.shared_string_from_rva == 0
        || o.section_main_rva == 0
        || o.try_redirect_section_rva == 0
        || o.sync_section_panel_rva == 0
        || o.canonical_section_rva == 0
        || o.parent_section_rva == 0
        || o.empty_any_element_rva == 0
        || o.gpui_div_rva == 0
        || o.div_into_any_rva == 0
        || o.shared_string_into_any_rva == 0
        || o.div_push_any_rva == 0
        || o.mana_text_new_rva == 0
        || o.div_child_mana_text_rva == 0
        || o.mana_button_new_rva == 0
        || o.div_child_mana_button_rva == 0
        || o.rgba_to_hsla_rva == 0
        || o.app_notify_rva == 0
    {
        return false;
    }
    let Some(cat0) = pe.rdata_slice(o.category_table_rva, 24) else {
        return false;
    };
    if u64::from_le_bytes(cat0[16..24].try_into().unwrap()) != 26 {
        return false;
    }
    let Some(st_bytes) = pe.text_slice(o.section_title_rva, 0x30) else {
        return false;
    };
    if find_jump_table_lea_rcx(st_bytes).is_none() {
        return false;
    }
    if o.version.starts_with("2.") && !pe.is_text_rva(o.panel_for_section_rva) {
        return false;
    }
    if o.v2_section_contains_key_rva != 0 {
        if !is_swisstable_contains_key(pe, o.v2_section_contains_key_rva) {
            return false;
        }
    } else if find_v2_section_contains_key(pe, o.section_main_rva).is_some() {
        return false;
    }
    pe.is_text_rva(o.section_visible_pred_rva)
        && is_gpui_div_fn(pe, o.gpui_div_rva)
        && pe.is_text_rva(o.mana_button_new_rva)
        && pe.is_text_rva(o.app_notify_rva)
}

pub fn resolve_offsets(
    pe: &PeView,
    version: &str,
    cache_path: Option<&Path>,
    try_github: bool,
    force_rescan: bool,
) -> Result<SettingsOffsets, String> {
    if !force_rescan {
        if let Some(cp) = cache_path {
            if let Ok(txt) = fs::read_to_string(cp) {
                if let Some(mut o) = parse_offsets_json(&txt, version, OffsetSource::Cache) {
                    if validate_offsets(pe, &o) {
                        o.scan_ms = 0;
                        return Ok(o);
                    }
                }
            }
        }
        if try_github {
            if let Some(body) = fetch_github_offsets_json() {
                if let Some(mut o) = parse_offsets_json(&body, version, OffsetSource::GitHub) {
                    if validate_offsets(pe, &o) {
                        o.scan_ms = 0;
                        if let Some(cp) = cache_path {
                            let _ = fs::write(cp, o.to_json());
                        }
                        return Ok(o);
                    }
                }
            }
        }
    }

    let found = auto_find_offsets(pe, version)?;
    if let Some(cp) = cache_path {
        let _ = fs::write(cp, found.to_json());
    }
    Ok(found)
}

fn parse_offsets_json(
    json: &str,
    expected_version: &str,
    source: OffsetSource,
) -> Option<SettingsOffsets> {
    let block = if let Some(ver) = extract_json_str(json, "version") {
        if ver != expected_version {
            return None;
        }
        json
    } else {
        let needle = format!("\"{expected_version}\"");
        let pos = json.find(&needle)?;
        let rest = &json[pos + needle.len()..];
        let brace = rest.find('{')?;
        let sub = &rest[brace..];
        let end = sub.find('}')?;
        &sub[..=end]
    };

    if source == OffsetSource::Cache
        && extract_json_u32(block, "schema") != Some(SettingsOffsets::CACHE_SCHEMA)
    {
        return None;
    }

    Some(SettingsOffsets {
        version: expected_version.to_string(),
        source,
        category_table_rva: extract_json_u32(block, "category_table_rva")?,
        staff_category_index: extract_json_u32(block, "staff_category_index").unwrap_or(4),
        injected_section_id: extract_json_u32(block, "injected_section_id").unwrap_or(0x17) as u8,
        sidebar_main_rva: extract_json_u32(block, "sidebar_main_rva").unwrap_or(0),
        section_visible_pred_rva: extract_json_u32(block, "section_visible_pred_rva")?,
        category_header_render_rva: extract_json_u32(block, "category_header_render_rva")?,
        section_title_rva: extract_json_u32(block, "section_title_rva")?,
        shared_string_from_rva: extract_json_u32(block, "shared_string_from_rva")?,
        section_main_rva: extract_json_u32(block, "section_main_rva")?,
        section_id_offset: extract_json_u32(block, "section_id_offset").unwrap_or(0x61f),
        section_main_env_abi: block.contains("\"section_main_env_abi\": true"),
        try_redirect_section_rva: extract_json_u32(block, "try_redirect_section_rva").unwrap_or(0),
        sync_section_panel_rva: extract_json_u32(block, "sync_section_panel_rva").unwrap_or(0),
        panel_for_section_rva: extract_json_u32(block, "panel_for_section_rva").unwrap_or(0),
        v2_section_contains_key_rva: extract_json_u32(block, "v2_section_contains_key_rva")
            .unwrap_or(0),
        canonical_section_rva: extract_json_u32(block, "canonical_section_rva").unwrap_or(0),
        parent_section_rva: extract_json_u32(block, "parent_section_rva").unwrap_or(0),
        empty_any_element_rva: extract_json_u32(block, "empty_any_element_rva")?,
        user_settings_drop_rva: extract_json_u32(block, "user_settings_drop_rva").unwrap_or(0),
        gpui_div_rva: extract_json_u32(block, "gpui_div_rva")?,
        div_into_any_rva: extract_json_u32(block, "div_into_any_rva")?,
        shared_string_into_any_rva: extract_json_u32(block, "shared_string_into_any_rva")
            .unwrap_or(0),
        div_push_any_rva: extract_json_u32(block, "div_push_any_rva")?,
        div_style_rva: extract_json_u32(block, "div_style_rva").unwrap_or(0),
        style_shift: extract_json_u32(block, "style_shift").unwrap_or(0),
        mana_text_new_rva: extract_json_u32(block, "mana_text_new_rva")?,
        div_child_mana_text_rva: extract_json_u32(block, "div_child_mana_text_rva")?,
        mana_button_new_rva: extract_json_u32(block, "mana_button_new_rva")?,
        div_child_mana_button_rva: extract_json_u32(block, "div_child_mana_button_rva")?,
        mana_button_variant_off: extract_json_u32(block, "mana_button_variant_off").unwrap_or(0x323),
        mana_button_size_off: extract_json_u32(block, "mana_button_size_off").unwrap_or(0x31d),
        mana_button_on_click_off: extract_json_u32(block, "mana_button_on_click_off").unwrap_or(0x298),
        rgba_to_hsla_rva: extract_json_u32(block, "rgba_to_hsla_rva")?,
        app_notify_rva: extract_json_u32(block, "app_notify_rva")?,
        panic_location_rva: extract_json_u32(block, "panic_location_rva")?,
        scan_ms: 0,
    })
}

fn extract_json_str(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let rest = &json[pos + needle.len()..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn extract_json_u32(json: &str, key: &str) -> Option<u32> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let rest = &json[pos + needle.len()..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let token = if let Some(stripped) = rest.strip_prefix('"') {
        let end = stripped.find('"')?;
        &stripped[..end]
    } else {
        let end = rest
            .find(|c: char| !c.is_ascii_alphanumeric() && c != 'x' && c != 'X')
            .unwrap_or(rest.len());
        &rest[..end]
    };
    if let Some(hex) = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        token.parse::<u32>().ok()
    }
}

// ============================================================================
// Windows PE File Version Reader (`version.dll`)
// ============================================================================

#[repr(C)]
struct VsFixedFileInfo {
    dw_signature: u32,
    dw_struc_version: u32,
    dw_file_version_ms: u32,
    dw_file_version_ls: u32,
    dw_product_version_ms: u32,
    dw_product_version_ls: u32,
    dw_file_flags_mask: u32,
    dw_file_flags: u32,
    dw_file_os: u32,
    dw_file_type: u32,
    dw_file_subtype: u32,
    dw_file_date_ms: u32,
    dw_file_date_ls: u32,
}

#[link(name = "version")]
extern "system" {
    fn GetFileVersionInfoSizeW(file: *const u16, handle: *mut u32) -> u32;
    fn GetFileVersionInfoW(file: *const u16, handle: u32, len: u32, data: *mut c_void) -> i32;
    fn VerQueryValueW(
        block: *const c_void,
        sub_block: *const u16,
        buf: *mut *mut c_void,
        len: *mut u32,
    ) -> i32;
}

pub fn read_file_version(path: &Path) -> String {
    let mut wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().collect();
    wide.push(0);
    unsafe {
        let mut handle = 0u32;
        let sz = GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle);
        if sz == 0 {
            return "unknown".into();
        }
        let mut buf = vec![0u8; sz as usize];
        if GetFileVersionInfoW(wide.as_ptr(), 0, sz, buf.as_mut_ptr() as *mut c_void) == 0 {
            return "unknown".into();
        }
        let root: [u16; 2] = [b'\\' as u16, 0];
        let mut info_ptr: *mut c_void = ptr::null_mut();
        let mut info_len = 0u32;
        if VerQueryValueW(
            buf.as_ptr() as *const c_void,
            root.as_ptr(),
            &mut info_ptr,
            &mut info_len,
        ) == 0
            || info_ptr.is_null()
            || (info_len as usize) < std::mem::size_of::<VsFixedFileInfo>()
        {
            return "unknown".into();
        }
        let ffi = &*(info_ptr as *const VsFixedFileInfo);
        let a = (ffi.dw_file_version_ms >> 16) & 0xFFFF;
        let b = ffi.dw_file_version_ms & 0xFFFF;
        let c = (ffi.dw_file_version_ls >> 16) & 0xFFFF;
        let d = ffi.dw_file_version_ls & 0xFFFF;
        format!("{a}.{b}.{c}.{d}")
    }
}

// ============================================================================
// Optional GitHub `offsets.json` fetcher (`winhttp.dll`, 1.5s fast timeout)
// ============================================================================

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        agent: *const u16,
        access_type: u32,
        proxy: *const u16,
        bypass: *const u16,
        flags: u32,
    ) -> *mut c_void;
    fn WinHttpSetTimeouts(h: *mut c_void, resolve: i32, connect: i32, send: i32, recv: i32) -> i32;
    fn WinHttpConnect(
        session: *mut c_void,
        server: *const u16,
        port: u16,
        reserved: u32,
    ) -> *mut c_void;
    fn WinHttpOpenRequest(
        connect: *mut c_void,
        verb: *const u16,
        object: *const u16,
        version: *const u16,
        referrer: *const u16,
        accept: *const *const u16,
        flags: u32,
    ) -> *mut c_void;
    fn WinHttpSendRequest(
        req: *mut c_void,
        headers: *const u16,
        headers_len: u32,
        optional: *mut c_void,
        opt_len: u32,
        total_len: u32,
        ctx: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(req: *mut c_void, reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(
        req: *mut c_void,
        info_level: u32,
        name: *const u16,
        buf: *mut c_void,
        buf_len: *mut u32,
        index: *mut u32,
    ) -> i32;
    fn WinHttpReadData(req: *mut c_void, buf: *mut c_void, to_read: u32, read: *mut u32) -> i32;
    fn WinHttpCloseHandle(h: *mut c_void) -> i32;
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

pub fn fetch_github_offsets_json() -> Option<String> {
    unsafe {
        let agent = to_wide("Leetcord-Offsets/0.1");
        let h_sess = WinHttpOpen(agent.as_ptr(), 0, ptr::null(), ptr::null(), 0);
        if h_sess.is_null() {
            return None;
        }
        WinHttpSetTimeouts(h_sess, 1200, 1200, 1200, 1500);
        let host = to_wide("raw.githubusercontent.com");
        let h_conn = WinHttpConnect(h_sess, host.as_ptr(), 443, 0);
        if h_conn.is_null() {
            WinHttpCloseHandle(h_sess);
            return None;
        }
        let verb = to_wide("GET");
        let path = to_wide("/99f9/leetcord/main/offsets.json");
        let h_req = WinHttpOpenRequest(
            h_conn,
            verb.as_ptr(),
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            0x0080_0000,
        );
        if h_req.is_null() {
            WinHttpCloseHandle(h_conn);
            WinHttpCloseHandle(h_sess);
            return None;
        }

        let mut result = None;
        if WinHttpSendRequest(h_req, ptr::null(), 0, ptr::null_mut(), 0, 0, 0) != 0
            && WinHttpReceiveResponse(h_req, ptr::null_mut()) != 0
        {
            let mut status = 0u32;
            let mut slen = 4u32;
            if WinHttpQueryHeaders(
                h_req,
                19 | 0x2000_0000,
                ptr::null(),
                &mut status as *mut u32 as *mut c_void,
                &mut slen,
                ptr::null_mut(),
            ) != 0
                && status == 200
            {
                let mut body = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let mut got = 0u32;
                    if WinHttpReadData(
                        h_req,
                        chunk.as_mut_ptr() as *mut c_void,
                        chunk.len() as u32,
                        &mut got,
                    ) == 0
                        || got == 0
                    {
                        break;
                    }
                    body.extend_from_slice(&chunk[..got as usize]);
                    if body.len() > 256 * 1024 {
                        break;
                    }
                }
                result = String::from_utf8(body).ok();
            }
        }

        WinHttpCloseHandle(h_req);
        WinHttpCloseHandle(h_conn);
        WinHttpCloseHandle(h_sess);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_schema_rejects_stale_json_and_accepts_current() {
        let stale = r#"{
  "version": "2.0.36492.0",
  "category_table_rva": "0x1",
  "section_visible_pred_rva": "0x2",
  "category_header_render_rva": "0x3",
  "section_title_rva": "0x4",
  "shared_string_from_rva": "0x5",
  "section_main_rva": "0x6",
  "empty_any_element_rva": "0x7",
  "gpui_div_rva": "0x8",
  "div_into_any_rva": "0x9",
  "div_push_any_rva": "0xa",
  "mana_text_new_rva": "0xb",
  "div_child_mana_text_rva": "0xc",
  "mana_button_new_rva": "0xd",
  "div_child_mana_button_rva": "0xe",
  "rgba_to_hsla_rva": "0xf",
  "app_notify_rva": "0x10",
  "panic_location_rva": "0x11"
}"#;
        assert!(parse_offsets_json(stale, "2.0.36492.0", OffsetSource::Cache).is_none());
        // Remote GitHub JSON without a local schema field stays readable
        assert!(parse_offsets_json(stale, "2.0.36492.0", OffsetSource::GitHub).is_some());

        let fresh = stale.replacen(
            "{\n",
            &format!("{{\n  \"schema\": {},\n", SettingsOffsets::CACHE_SCHEMA),
            1,
        );
        assert!(parse_offsets_json(&fresh, "2.0.36492.0", OffsetSource::Cache).is_some());
    }

    #[test]
    #[ignore]
    fn verify_all_installed_phoenix_binaries() {
        let local = std::env::var("LOCALAPPDATA").unwrap();
        let mut exes = Vec::new();
        for (dir, exe_name) in [
            ("DiscordCanary", "DiscordCanary.exe"),
            ("Discord", "Discord.exe"),
            ("DiscordPTB", "DiscordPTB.exe"),
        ] {
            let root = std::path::PathBuf::from(&local).join(dir);
            if let Ok(rd) = fs::read_dir(&root) {
                for ent in rd.flatten() {
                    let name = ent.file_name().to_string_lossy().into_owned();
                    if name.starts_with("phoenix-") {
                        let p = ent.path().join(exe_name);
                        if p.exists() {
                            exes.push((name, p));
                        }
                    }
                }
            }
        }
        assert!(!exes.is_empty(), "No installed Phoenix binaries found");
        for (tag, path) in exes {
            let ver = read_file_version(&path);
            let bytes = fs::read(&path).expect("read exe");
            let pe = PeView::from_disk_bytes(&bytes).expect("parse PE");
            let off = auto_find_offsets(&pe, &ver)
                .unwrap_or_else(|e| panic!("auto_find_offsets failed on {tag} ({ver}): {e}"));
            assert!(
                validate_offsets(&pe, &off),
                "validate_offsets failed on {tag} ({ver})"
            );
            // Verify round-trip JSON + schema check
            let json = off.to_json();
            let parsed = parse_offsets_json(&json, &ver, OffsetSource::Cache)
                .expect("round-trip cache parse failed");
            assert!(validate_offsets(&pe, &parsed));

            // Verify EVERY installed Settings detour target is hookable by detour.rs!
            let hook_targets = [
                ("section_visible_pred", off.section_visible_pred_rva),
                ("category_header_render", off.category_header_render_rva),
                ("section_title", off.section_title_rva),
                ("section_main", off.section_main_rva),
                ("try_redirect_section", off.try_redirect_section_rva),
                ("sync_section_panel", off.sync_section_panel_rva),
                ("panel_for_section", off.panel_for_section_rva),
                ("v2_section_contains_key", off.v2_section_contains_key_rva),
            ];
            for (hname, rva) in hook_targets {
                if rva != 0 {
                    let slice = pe.text_slice(rva, 32).expect("text slice");
                    assert!(
                        crate::detour::can_hook_slice(slice),
                        "{tag} ({ver}): {hname} @ 0x{rva:x} NOT hookable by detour.rs!"
                    );
                }
            }
            println!(
                "PASS {tag} (v{ver}): {}/{} offsets in {}ms | sec=0x{:x}(env={}) panel=0x{:x} v2_ck=0x{:x} div=0x{:x} canon=0x{:x}",
                off.resolved_count(),
                SettingsOffsets::TOTAL_COUNT,
                off.scan_ms,
                off.section_main_rva,
                off.section_main_env_abi,
                off.panel_for_section_rva,
                off.v2_section_contains_key_rva,
                off.gpui_div_rva,
                off.canonical_section_rva,
            );
        }
    }
}
