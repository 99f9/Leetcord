//! Built-in native Leetcord plugins.

pub mod better_screenshare;
pub mod custom_dns;
pub mod ext_loader;
pub mod fake_mute_deafen;
pub mod follow_user;
pub mod msglog;
pub mod msglog_diff;
pub mod no_telemetry;
pub mod platform_spoofer;
pub mod proxy;
pub mod silent_call;
pub mod silent_typing;
pub mod stereo;
pub mod stereo_dsp;
pub mod stereo_screenshare;

/// Fast wildcard AOB scanner (`None` = wildcard byte) using a 4-byte concrete anchor.
pub fn scan_aob(haystack: &[u8], pattern: &[Option<u8>]) -> Vec<usize> {
    let plen = pattern.len();
    if plen == 0 || haystack.len() < plen {
        return Vec::new();
    }

    let mut best_start = 0usize;
    let mut best_len = 0usize;
    let mut cur_start = 0usize;
    let mut cur_len = 0usize;
    for (idx, b) in pattern.iter().enumerate() {
        if b.is_some() {
            if cur_len == 0 {
                cur_start = idx;
            }
            cur_len += 1;
            if cur_len > best_len {
                best_start = cur_start;
                best_len = cur_len;
            }
        } else {
            cur_len = 0;
        }
    }
    if best_len == 0 {
        return Vec::new();
    }

    let max_start = haystack.len() - plen;
    let mut hits = Vec::new();

    if best_len >= 4 {
        let needle = u32::from_ne_bytes([
            pattern[best_start].unwrap(),
            pattern[best_start + 1].unwrap(),
            pattern[best_start + 2].unwrap(),
            pattern[best_start + 3].unwrap(),
        ]);
        let mut i = 0usize;
        while i <= max_start {
            let off = i + best_start;
            let word = u32::from_ne_bytes([
                haystack[off],
                haystack[off + 1],
                haystack[off + 2],
                haystack[off + 3],
            ]);
            if word == needle {
                let mut matched = true;
                for (k, pat_b) in pattern.iter().enumerate() {
                    if let Some(b) = *pat_b {
                        if haystack[i + k] != b {
                            matched = false;
                            break;
                        }
                    }
                }
                if matched {
                    hits.push(i);
                }
            }
            i += 1;
        }
    } else {
        let anchor_byte = pattern[best_start].unwrap();
        let mut i = 0usize;
        while i <= max_start {
            if haystack[i + best_start] == anchor_byte {
                let mut matched = true;
                for (k, pat_b) in pattern.iter().enumerate() {
                    if let Some(b) = *pat_b {
                        if haystack[i + k] != b {
                            matched = false;
                            break;
                        }
                    }
                }
                if matched {
                    hits.push(i);
                }
            }
            i += 1;
        }
    }
    hits
}
