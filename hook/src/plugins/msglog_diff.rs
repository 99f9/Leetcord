//! Exact Rust port of Illegalcord / Vencord MessageLogger `diffUtils.ts`.
//!
//! Features:
//! - Discord-aware tokenizer: `<@...>`, `<a:emoji:id>`, `<t:...>`, `</cmd:id>`,
//!   URLs with smart trailing punctuation trimming, keycap emojis, words (with apostrophes),
//!   whitespace/newlines, punctuation, and non-ASCII symbols/emojis.
//! - Weighted LCS dynamic programming (`token_weight`, `MAX_DP_CELLS = 250_000`) with
//!   fast common prefix/suffix stripping.
//! - Character-level refinement (`refine_edit`) for typo fixes (>50% shared chars).
//! - Collapsible space merging between adjacent non-refined edits (`is_collapsible_space`).
//! - `diff_would_break_markdown` guard matching Illegalcord's exact regex.
//! - Zero external crates.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    Unchanged,
    Removed,
    Added,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffPart {
    pub kind: DiffKind,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenKind {
    Word,
    Space,
    Punct,
    Atomic,
}

#[derive(Clone, Debug)]
struct Token {
    text: String,
    kind: TokenKind,
}

#[derive(Clone, Debug)]
struct TokenOp<T> {
    kind: DiffKind,
    token: T,
}

enum Segment {
    Unchanged {
        tokens: Vec<Token>,
    },
    Edit {
        removed: Vec<Token>,
        added: Vec<Token>,
        refined: Option<Vec<DiffPart>>,
    },
}

const MAX_DP_CELLS: usize = 250_000;

fn has_unmatched_close(s: &str, open: char, close: char) -> bool {
    let mut depth = 0i32;
    for ch in s.chars() {
        if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
        }
    }
    depth < 0
}

fn trim_url(url: &str) -> &str {
    let mut end = url.len();
    while end > 0 {
        let Some(ch) = url[..end].chars().next_back() else {
            break;
        };
        let clen = ch.len_utf8();
        if matches!(ch, '.' | ',' | '!' | '?' | ';' | ':' | '\'' | '"') {
            end -= clen;
        } else if ch == ')' && has_unmatched_close(&url[..end], '(', ')') {
            end -= clen;
        } else if ch == ']' && has_unmatched_close(&url[..end], '[', ']') {
            end -= clen;
        } else {
            break;
        }
    }
    &url[..end]
}

/// Matches Discord atomic tokens:
/// `<a:name:123>`, `<:name:123>`, `<@123>`, `<@!123>`, `<@&123>`, `<#123>`,
/// `<t:123456:R>`, `</cmd name:123>`, `<id:customize>`.
fn match_discord_token(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    if b.first().copied() != Some(b'<') {
        return None;
    }
    let close = s.find('>')?;
    let inner = &s[1..close];
    if inner.is_empty() || inner.contains('<') || inner.contains('\n') {
        return None;
    }
    let valid = if let Some(rest) = inner.strip_prefix("a:").or_else(|| inner.strip_prefix(':')) {
        // emoji: \w+:\d+
        rest.split_once(':')
            .map(|(n, id)| {
                !n.is_empty()
                    && n.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    && !id.is_empty()
                    && id.bytes().all(|c| c.is_ascii_digit())
            })
            .unwrap_or(false)
    } else if let Some(rest) = inner
        .strip_prefix("@!")
        .or_else(|| inner.strip_prefix("@&"))
        .or_else(|| inner.strip_prefix('@'))
        .or_else(|| inner.strip_prefix('#'))
    {
        !rest.is_empty() && rest.bytes().all(|c| c.is_ascii_digit())
    } else if let Some(rest) = inner.strip_prefix("t:") {
        let (ts, style_opt) = match rest.split_once(':') {
            Some((t, st)) => (t, Some(st)),
            None => (rest, None),
        };
        let ts_clean = ts.strip_prefix('-').unwrap_or(ts);
        let ts_ok = !ts_clean.is_empty() && ts_clean.bytes().all(|c| c.is_ascii_digit());
        let st_ok = match style_opt {
            None => true,
            Some(st) => matches!(st, "t" | "T" | "d" | "D" | "f" | "F" | "R"),
        };
        ts_ok && st_ok
    } else if let Some(rest) = inner.strip_prefix('/') {
        rest.split_once(':')
            .map(|(name, id)| {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b' ' || c == b'-')
                    && !id.is_empty()
                    && id.bytes().all(|c| c.is_ascii_digit())
            })
            .unwrap_or(false)
    } else if let Some(rest) = inner.strip_prefix("id:") {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    } else {
        false
    };
    if valid {
        Some(close + 1)
    } else {
        None
    }
}

fn match_url(s: &str) -> Option<usize> {
    if !(s.starts_with("http://") || s.starts_with("https://")) {
        return None;
    }
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        if ch.is_whitespace() || ch == '<' || ch == '>' {
            break;
        }
        end = idx + ch.len_utf8();
    }
    let trimmed = trim_url(&s[..end]);
    let scheme_end = trimmed.find("://")? + 3;
    if trimmed.len() > scheme_end {
        Some(trimmed.len())
    } else {
        None
    }
}

fn match_keycap(s: &str) -> Option<usize> {
    let mut it = s.chars();
    let first = it.next()?;
    if !matches!(first, '0'..='9' | '#' | '*') {
        return None;
    }
    let second = it.next()?;
    if second == '\u{20E3}' {
        return Some(first.len_utf8() + second.len_utf8());
    }
    if second == '\u{FE0F}' {
        if let Some(third) = it.next() {
            if third == '\u{20E3}' {
                return Some(first.len_utf8() + second.len_utf8() + third.len_utf8());
            }
        }
    }
    None
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn match_word(s: &str) -> Option<usize> {
    let mut chars = s.char_indices().peekable();
    let (_, first) = *chars.peek()?;
    if !is_word_char(first) {
        return None;
    }
    let mut end = 0usize;
    while let Some(&(idx, ch)) = chars.peek() {
        if is_word_char(ch) {
            end = idx + ch.len_utf8();
            chars.next();
        } else if (ch == '\'' || ch == '\u{2019}') && end > 0 {
            let mut look = chars.clone();
            look.next();
            if let Some(&(_, next_ch)) = look.peek() {
                if is_word_char(next_ch) {
                    end = idx + ch.len_utf8();
                    chars.next();
                    continue;
                }
            }
            break;
        } else {
            break;
        }
    }
    if end > 0 { Some(end) } else { None }
}

fn match_space(s: &str) -> Option<usize> {
    if s.starts_with("\r\n") {
        return Some(2);
    }
    if s.starts_with('\n') {
        return Some(1);
    }
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        if ch.is_whitespace() && ch != '\r' && ch != '\n' {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end > 0 { Some(end) } else { None }
}

fn tokenize_message(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < text.len() {
        let rest = &text[i..];
        if rest.starts_with('<') {
            if let Some(n) = match_discord_token(rest) {
                tokens.push(Token {
                    text: rest[..n].to_string(),
                    kind: TokenKind::Atomic,
                });
                i += n;
                continue;
            }
        }
        if rest.starts_with('h') {
            if let Some(n) = match_url(rest) {
                tokens.push(Token {
                    text: rest[..n].to_string(),
                    kind: TokenKind::Atomic,
                });
                i += n;
                continue;
            }
        }
        if let Some(n) = match_keycap(rest) {
            tokens.push(Token {
                text: rest[..n].to_string(),
                kind: TokenKind::Atomic,
            });
            i += n;
            continue;
        }
        if let Some(n) = match_word(rest) {
            tokens.push(Token {
                text: rest[..n].to_string(),
                kind: TokenKind::Word,
            });
            i += n;
            continue;
        }
        if let Some(n) = match_space(rest) {
            tokens.push(Token {
                text: rest[..n].to_string(),
                kind: TokenKind::Space,
            });
            i += n;
            continue;
        }
        let ch = rest.chars().next().unwrap();
        let n = ch.len_utf8();
        let kind = if ch.is_ascii() || ch.is_ascii_punctuation() {
            TokenKind::Punct
        } else {
            TokenKind::Atomic
        };
        tokens.push(Token {
            text: rest[..n].to_string(),
            kind,
        });
        i += n;
    }
    tokens
}

fn token_weight(token: &Token) -> i32 {
    if matches!(token.kind, TokenKind::Space | TokenKind::Punct) {
        return 1;
    }
    (token.text.chars().count() as i32 * 4).max(16)
}

fn diff_sequence<T: Clone, FKey, FWeight>(
    old_items: &[T],
    new_items: &[T],
    get_key: FKey,
    get_weight: FWeight,
) -> Vec<TokenOp<T>>
where
    FKey: Fn(&T) -> &str,
    FWeight: Fn(&T) -> i32,
{
    let min_len = old_items.len().min(new_items.len());
    let mut prefix = 0usize;
    while prefix < min_len && get_key(&old_items[prefix]) == get_key(&new_items[prefix]) {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < min_len - prefix
        && get_key(&old_items[old_items.len() - 1 - suffix])
            == get_key(&new_items[new_items.len() - 1 - suffix])
    {
        suffix += 1;
    }

    let mut ops = Vec::with_capacity(old_items.len() + new_items.len());
    for item in &old_items[..prefix] {
        ops.push(TokenOp {
            kind: DiffKind::Unchanged,
            token: item.clone(),
        });
    }

    let old_mid = &old_items[prefix..old_items.len() - suffix];
    let new_mid = &new_items[prefix..new_items.len() - suffix];
    let n = old_mid.len();
    let m = new_mid.len();

    if n == 0 || m == 0 || n.saturating_mul(m) > MAX_DP_CELLS {
        for item in old_mid {
            ops.push(TokenOp {
                kind: DiffKind::Removed,
                token: item.clone(),
            });
        }
        for item in new_mid {
            ops.push(TokenOp {
                kind: DiffKind::Added,
                token: item.clone(),
            });
        }
    } else {
        let cols = m + 1;
        let mut dp = vec![0i32; (n + 1) * cols];
        for i in 1..=n {
            let old_key = get_key(&old_mid[i - 1]);
            let weight = get_weight(&old_mid[i - 1]);
            let row = i * cols;
            let prev_row = (i - 1) * cols;
            for j in 1..=m {
                if old_key == get_key(&new_mid[j - 1]) {
                    dp[row + j] = dp[prev_row + j - 1] + weight;
                } else {
                    let up = dp[prev_row + j];
                    let left = dp[row + j - 1];
                    dp[row + j] = if up >= left { up } else { left };
                }
            }
        }

        let mut mid_ops = Vec::with_capacity(n + m);
        let mut i = n;
        let mut j = m;
        while i > 0 || j > 0 {
            if i > 0 && j > 0 && get_key(&old_mid[i - 1]) == get_key(&new_mid[j - 1]) {
                mid_ops.push(TokenOp {
                    kind: DiffKind::Unchanged,
                    token: old_mid[i - 1].clone(),
                });
                i -= 1;
                j -= 1;
            } else if j > 0 && (i == 0 || dp[i * cols + (j - 1)] >= dp[(i - 1) * cols + j]) {
                mid_ops.push(TokenOp {
                    kind: DiffKind::Added,
                    token: new_mid[j - 1].clone(),
                });
                j -= 1;
            } else {
                mid_ops.push(TokenOp {
                    kind: DiffKind::Removed,
                    token: old_mid[i - 1].clone(),
                });
                i -= 1;
            }
        }
        mid_ops.reverse();
        ops.extend(mid_ops);
    }

    for item in &old_items[old_items.len() - suffix..] {
        ops.push(TokenOp {
            kind: DiffKind::Unchanged,
            token: item.clone(),
        });
    }
    ops
}

fn push_part(parts: &mut Vec<DiffPart>, kind: DiffKind, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = parts.last_mut() {
        if last.kind == kind {
            last.text.push_str(text);
            return;
        }
    }
    parts.push(DiffPart {
        kind,
        text: text.to_string(),
    });
}

fn join_tokens(tokens: &[Token]) -> String {
    let mut s = String::new();
    for t in tokens {
        s.push_str(&t.text);
    }
    s
}

fn refine_edit(removed: &[Token], added: &[Token]) -> Option<Vec<DiffPart>> {
    if removed.is_empty() || added.is_empty() {
        return None;
    }
    if removed
        .iter()
        .any(|t| matches!(t.kind, TokenKind::Space | TokenKind::Atomic))
        || added
            .iter()
            .any(|t| matches!(t.kind, TokenKind::Space | TokenKind::Atomic))
    {
        return None;
    }
    if !removed.iter().any(|t| t.kind == TokenKind::Word)
        || !added.iter().any(|t| t.kind == TokenKind::Word)
    {
        return None;
    }

    let old_chars: Vec<String> = join_tokens(removed)
        .chars()
        .map(|c| c.to_string())
        .collect();
    let new_chars: Vec<String> = join_tokens(added)
        .chars()
        .map(|c| c.to_string())
        .collect();
    let ops = diff_sequence(&old_chars, &new_chars, |s| s.as_str(), |_| 1);

    let mut kept = 0usize;
    let mut parts = Vec::new();
    for op in ops {
        if op.kind == DiffKind::Unchanged {
            kept += 1;
        }
        push_part(&mut parts, op.kind, &op.token);
    }

    if kept * 2 > old_chars.len().max(new_chars.len()) {
        Some(parts)
    } else {
        None
    }
}

fn is_collapsible_space(tokens: &[Token]) -> bool {
    tokens
        .iter()
        .all(|t| t.kind == TokenKind::Space && !t.text.contains('\n'))
}

/// Computes Illegalcord-compatible word + character-refined diff between `old_text` and `new_text`.
pub fn create_message_diff(old_text: &str, new_text: &str) -> Vec<DiffPart> {
    if old_text == new_text {
        return if old_text.is_empty() {
            Vec::new()
        } else {
            vec![DiffPart {
                kind: DiffKind::Unchanged,
                text: old_text.to_string(),
            }]
        };
    }

    let old_toks = tokenize_message(old_text);
    let new_toks = tokenize_message(new_text);
    let ops = diff_sequence(&old_toks, &new_toks, |t| t.text.as_str(), token_weight);

    let mut segments: Vec<Segment> = Vec::new();
    for op in ops {
        match op.kind {
            DiffKind::Unchanged => {
                if let Some(Segment::Unchanged { tokens }) = segments.last_mut() {
                    tokens.push(op.token);
                } else {
                    segments.push(Segment::Unchanged {
                        tokens: vec![op.token],
                    });
                }
            }
            DiffKind::Removed => {
                if let Some(Segment::Edit { removed, .. }) = segments.last_mut() {
                    removed.push(op.token);
                } else {
                    segments.push(Segment::Edit {
                        removed: vec![op.token],
                        added: Vec::new(),
                        refined: None,
                    });
                }
            }
            DiffKind::Added => {
                if let Some(Segment::Edit { added, .. }) = segments.last_mut() {
                    added.push(op.token);
                } else {
                    segments.push(Segment::Edit {
                        removed: Vec::new(),
                        added: vec![op.token],
                        refined: None,
                    });
                }
            }
        }
    }

    for seg in &mut segments {
        if let Segment::Edit {
            removed,
            added,
            refined,
        } = seg
        {
            *refined = refine_edit(removed, added);
        }
    }

    let mut merged: Vec<Segment> = Vec::new();
    for seg in segments {
        let can_merge = if let Segment::Edit {
            refined: None, ..
        } = &seg
        {
            if merged.len() >= 2 {
                let prev_is_space = matches!(
                    &merged[merged.len() - 1],
                    Segment::Unchanged { tokens } if is_collapsible_space(tokens)
                );
                let prev_edit_unrefined = matches!(
                    &merged[merged.len() - 2],
                    Segment::Edit { refined: None, .. }
                );
                prev_is_space && prev_edit_unrefined
            } else {
                false
            }
        } else {
            false
        };

        if can_merge {
            let Some(Segment::Unchanged { tokens: sp }) = merged.pop() else {
                unreachable!();
            };
            let Segment::Edit {
                removed: cur_r,
                added: cur_a,
                ..
            } = seg
            else {
                unreachable!();
            };
            if let Some(Segment::Edit { removed, added, .. }) = merged.last_mut() {
                removed.extend(sp.iter().cloned());
                removed.extend(cur_r);
                added.extend(sp);
                added.extend(cur_a);
            }
        } else {
            merged.push(seg);
        }
    }

    let mut result = Vec::new();
    for seg in merged {
        match seg {
            Segment::Unchanged { tokens } => {
                push_part(&mut result, DiffKind::Unchanged, &join_tokens(&tokens));
            }
            Segment::Edit {
                removed,
                added,
                refined,
            } => {
                if let Some(parts) = refined {
                    for p in parts {
                        push_part(&mut result, p.kind, &p.text);
                    }
                } else {
                    push_part(&mut result, DiffKind::Removed, &join_tokens(&removed));
                    push_part(&mut result, DiffKind::Added, &join_tokens(&added));
                }
            }
        }
    }
    result
}

/// Filters diff parts for `"original"` (unchanged + removed) or `"updated"` (unchanged + added),
/// merging adjacent parts of the same kind — exact match to Illegalcord's `buildViewSegments`.
pub fn build_view_segments(parts: &[DiffPart], show_original: bool) -> Vec<DiffPart> {
    let mut out = Vec::new();
    for p in parts {
        if (show_original && p.kind == DiffKind::Added)
            || (!show_original && p.kind == DiffKind::Removed)
        {
            continue;
        }
        push_part(&mut out, p.kind, &p.text);
    }
    out
}

/// Matches Illegalcord's `DIFF_BREAKING_MARKDOWN_RE` guard so rich markdown messages
/// don't get mangled by inline diff wrappers.
pub fn diff_would_break_markdown(previous: &str, current: &str) -> bool {
    has_breaking_markdown(previous) || has_breaking_markdown(current)
}

fn has_breaking_markdown(s: &str) -> bool {
    if s.contains('`')
        || s.contains("~~")
        || s.contains("||")
        || s.contains('*')
        || s.contains('_')
    {
        return true;
    }
    // Check `[text](url)` markdown links
    if let Some(lb) = s.find('[') {
        if let Some(rb) = s[lb + 1..].find("](") {
            let after = &s[lb + 1 + rb + 2..];
            if after.contains(')') {
                return true;
            }
        }
    }
    for line in s.lines() {
        let t = line.trim_start();
        if t.starts_with("# ")
            || t.starts_with("## ")
            || t.starts_with("### ")
            || t.starts_with("-# ")
            || t.starts_with(">>> ")
            || t.starts_with("> ")
            || t.starts_with("- ")
            || t.starts_with("* ")
        {
            return true;
        }
        // Numbered list `1. `
        let digits = t.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && t[digits..].starts_with(". ") {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_diff_replaces_changed_word() {
        let parts = create_message_diff("hello world today", "hello rust today");
        assert_eq!(
            parts,
            vec![
                DiffPart { kind: DiffKind::Unchanged, text: "hello ".into() },
                DiffPart { kind: DiffKind::Removed, text: "world".into() },
                DiffPart { kind: DiffKind::Added, text: "rust".into() },
                DiffPart { kind: DiffKind::Unchanged, text: " today".into() },
            ]
        );
    }

    #[test]
    fn char_refinement_highlights_small_typo() {
        let parts = create_message_diff("helo world", "hello world");
        assert_eq!(
            parts,
            vec![
                DiffPart { kind: DiffKind::Unchanged, text: "hel".into() },
                DiffPart { kind: DiffKind::Added, text: "l".into() },
                DiffPart { kind: DiffKind::Unchanged, text: "o world".into() },
            ]
        );
    }

    #[test]
    fn discord_tokens_and_urls_stay_atomic() {
        let parts = create_message_diff(
            "check <@123456> https://example.com/a.",
            "check <@999999> https://example.com/b.",
        );
        assert!(parts.iter().any(|p| p.kind == DiffKind::Removed && p.text.contains("<@123456>")));
        assert!(parts.iter().any(|p| p.kind == DiffKind::Added && p.text.contains("<@999999>")));
    }

    #[test]
    fn view_segments_separate_original_and_updated() {
        let parts = create_message_diff("old cat", "new cat");
        let orig = build_view_segments(&parts, true);
        let upd = build_view_segments(&parts, false);
        assert_eq!(orig[0].kind, DiffKind::Removed);
        assert_eq!(orig[0].text, "old");
        assert_eq!(upd[0].kind, DiffKind::Added);
        assert_eq!(upd[0].text, "new");
    }

    #[test]
    fn breaking_markdown_detected() {
        assert!(diff_would_break_markdown("normal", "**bold**"));
        assert!(diff_would_break_markdown("`code`", "plain"));
        assert!(diff_would_break_markdown("- item", "plain"));
        assert!(!diff_would_break_markdown("hello world!", "hello rust!"));
    }
}
