//! Search Everywhere & Command Palette helpers adapted from `Augani/adabraka-ui` (MIT).

use gpui::{IntoElement, ParentElement as _, SharedString, Styled as _, div};

/// A searchable entry for Search Everywhere / Command Palette popups.
#[derive(Clone, Debug)]
pub struct PaletteEntry {
    pub id: SharedString,
    pub category: SharedString,
    pub title: SharedString,
    pub subtitle: SharedString,
    pub shortcut: Option<SharedString>,
}

impl PaletteEntry {
    pub fn new(
        id: impl Into<SharedString>,
        category: impl Into<SharedString>,
        title: impl Into<SharedString>,
        subtitle: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            category: category.into(),
            title: title.into(),
            subtitle: subtitle.into(),
            shortcut: None,
        }
    }

    pub fn shortcut(mut self, keys: impl Into<SharedString>) -> Self {
        self.shortcut = Some(keys.into());
        self
    }
}

fn find_ascii_subslice_icase(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|win| win.eq_ignore_ascii_case(needle))
}

#[inline]
fn is_word_sep(ch: char) -> bool {
    ch.is_ascii_whitespace()
        || matches!(ch, '_' | '-' | '.' | '/' | ':' | '(' | ')' | '[' | ']' | ',')
}

fn score_single_token_ascii(token: &[u8], candidate: &str) -> Option<i32> {
    let cand = candidate.trim();
    if cand.is_empty() {
        return None;
    }
    let cb = cand.as_bytes();
    if cb.eq_ignore_ascii_case(token) {
        return Some(1000);
    }
    if cb.len() >= token.len() && cb[..token.len()].eq_ignore_ascii_case(token) {
        return Some(780 - (cb.len().saturating_sub(token.len()) as i32).min(80));
    }

    // Zero-allocation word-boundary scan
    let mut best_word_score: Option<i32> = None;
    let mut i = 0usize;
    while i < cb.len() {
        let prev = if i > 0 { cb[i - 1] } else { b' ' };
        let b = cb[i];
        let is_sep = b.is_ascii_whitespace()
            || matches!(
                b,
                b'_' | b'-' | b'.' | b'/' | b':' | b'(' | b')' | b'[' | b']' | b','
            );
        if is_sep {
            i += 1;
            continue;
        }
        let prev_sep = prev.is_ascii_whitespace()
            || matches!(
                prev,
                b'_' | b'-' | b'.' | b'/' | b':' | b'(' | b')' | b'[' | b']' | b','
            );
        let camel = i > 0
            && b.is_ascii_uppercase()
            && (prev.is_ascii_lowercase() || prev.is_ascii_digit());
        if i == 0 || prev_sep || camel {
            let mut w_end = i + 1;
            while w_end < cb.len() {
                let nb = cb[w_end];
                let n_sep = nb.is_ascii_whitespace()
                    || matches!(
                        nb,
                        b'_' | b'-' | b'.' | b'/' | b':' | b'(' | b')' | b'[' | b']' | b','
                    );
                let n_camel = nb.is_ascii_uppercase()
                    && (cb[w_end - 1].is_ascii_lowercase() || cb[w_end - 1].is_ascii_digit());
                if n_sep || n_camel {
                    break;
                }
                w_end += 1;
            }
            let word = &cb[i..w_end];
            if word.len() >= token.len() && word[..token.len()].eq_ignore_ascii_case(token) {
                let sc = if word.len() == token.len() {
                    720 - (i as i32).min(100)
                } else {
                    640 - (i as i32).min(100)
                };
                best_word_score = Some(best_word_score.map_or(sc, |prev_s| prev_s.max(sc)));
            }
            i = w_end;
        } else {
            i += 1;
        }
    }
    if let Some(sc) = best_word_score {
        return Some(sc);
    }

    if let Some(pos) = find_ascii_subslice_icase(cb, token) {
        return Some(500 - (pos as i32).min(200));
    }

    // Zero-allocation ordered subsequence match
    let mut qi = 0usize;
    let mut prev_match: Option<usize> = None;
    let mut seq_score: i32 = 160;
    for (ti, &b) in cb.iter().enumerate() {
        let lb = b.to_ascii_lowercase();
        let qt = token[qi].to_ascii_lowercase();
        if lb == qt {
            if prev_match == Some(ti.saturating_sub(1)) {
                seq_score += 28;
            } else if let Some(pm) = prev_match {
                seq_score -= ((ti - pm) as i32).min(12) * 2;
            }
            let at_word_start = ti == 0 || !cb[ti - 1].is_ascii_alphanumeric();
            if at_word_start {
                seq_score += 26;
            }
            prev_match = Some(ti);
            qi += 1;
            if qi == token.len() {
                return Some(seq_score.max(95));
            }
        }
    }

    None
}

fn split_word_segments(s: &str) -> Vec<(usize, String)> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_start = 0;

    for (ix, &ch) in chars.iter().enumerate() {
        let is_sep = is_word_sep(ch);
        let is_camel_split = !cur.is_empty()
            && ch.is_uppercase()
            && chars
                .get(ix.saturating_sub(1))
                .is_some_and(|p| p.is_lowercase() || p.is_ascii_digit());

        if is_sep {
            if !cur.is_empty() {
                out.push((cur_start, std::mem::take(&mut cur)));
            }
        } else if is_camel_split {
            out.push((cur_start, std::mem::take(&mut cur)));
            cur_start = ix;
            cur.push(ch.to_ascii_lowercase());
        } else {
            if cur.is_empty() {
                cur_start = ix;
            }
            cur.push(ch.to_ascii_lowercase());
        }
    }
    if !cur.is_empty() {
        out.push((cur_start, cur));
    }
    out
}

/// Optimal String Alignment (restricted Damerau-Levenshtein) distance between two char slices.
/// Treats adjacent character transpositions as cost 1 so common typing swaps match cleanly.
fn damerau_distance(a: &[char], b: &[char]) -> usize {
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let width = m + 1;
    let mut dp = vec![0usize; (n + 1) * width];
    for i in 0..=n {
        dp[i * width] = i;
    }
    for j in 0..=m {
        dp[j] = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (dp[(i - 1) * width + j] + 1)
                .min(dp[i * width + (j - 1)] + 1)
                .min(dp[(i - 1) * width + (j - 1)] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(dp[(i - 2) * width + (j - 2)] + cost);
            }
            dp[i * width + j] = best;
        }
    }
    dp[n * width + m]
}

fn score_single_token(token: &str, candidate: &str) -> Option<i32> {
    if token.is_empty() {
        return Some(10);
    }
    if token.is_ascii() && candidate.is_ascii() {
        if let Some(sc) = score_single_token_ascii(token.as_bytes(), candidate) {
            return Some(sc);
        }
    }

    let text = candidate.trim().to_ascii_lowercase();
    if text.is_empty() {
        return None;
    }
    if text == token {
        return Some(1000);
    }
    if text.starts_with(token) {
        return Some(780 - (text.len().saturating_sub(token.len()) as i32).min(80));
    }

    let words = split_word_segments(candidate);
    for (pos, w) in &words {
        if w == token {
            return Some(720 - (*pos as i32).min(100));
        }
        if w.starts_with(token) {
            return Some(640 - (*pos as i32).min(100));
        }
    }

    if let Some(pos) = text.find(token) {
        return Some(500 - (pos as i32).min(200));
    }

    let t_chars: Vec<char> = text.chars().collect();
    let q_chars: Vec<char> = token.chars().collect();

    let mut qi = 0usize;
    let mut prev_match: Option<usize> = None;
    let mut seq_score: i32 = 160;
    for (ti, &ch) in t_chars.iter().enumerate() {
        if qi < q_chars.len() && ch == q_chars[qi] {
            if prev_match == Some(ti.saturating_sub(1)) {
                seq_score += 28;
            } else if prev_match.is_some() {
                seq_score -= ((ti - prev_match.unwrap_or(0)) as i32).min(12) * 2;
            }
            let at_word_start = ti == 0
                || t_chars
                    .get(ti.saturating_sub(1))
                    .is_some_and(|p| !p.is_alphanumeric());
            if at_word_start {
                seq_score += 26;
            }
            prev_match = Some(ti);
            qi += 1;
        }
    }
    if qi == q_chars.len() {
        return Some(seq_score.max(95));
    }

    // Typo-tolerant fallback for non-numeric short queries
    if token.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let q_len = q_chars.len();
    let max_dist = match q_len {
        0..=1 => 0,
        2..=4 => 1,
        5..=8 => 2,
        _ => 3,
    };
    if max_dist == 0 || q_len > 24 || t_chars.len() > 72 {
        return None;
    }

    let mut best_dist = usize::MAX;
    let check_slice = |slice: &[char], best: &mut usize| {
        if q_len == 2 {
            if slice.len() == 2 && slice[0] == q_chars[1] && slice[1] == q_chars[0] {
                *best = (*best).min(1);
            }
            return;
        }
        if slice.len().abs_diff(q_len) > max_dist {
            return;
        }
        let d = damerau_distance(&q_chars, slice);
        if d <= max_dist {
            *best = (*best).min(d);
        }
    };

    for (_, w) in &words {
        let w_chars: Vec<char> = w.chars().collect();
        check_slice(&w_chars, &mut best_dist);
        let min_l = q_len.saturating_sub(max_dist).max(2);
        let max_l = (q_len + max_dist).min(w_chars.len());
        for l in min_l..=max_l {
            check_slice(&w_chars[..l], &mut best_dist);
        }
    }

    if t_chars.len() <= 56 && q_len >= 3 {
        let min_w = q_len.saturating_sub(max_dist).max(2);
        let max_w = (q_len + max_dist).min(t_chars.len());
        for win_len in min_w..=max_w {
            for start in 0..=t_chars.len().saturating_sub(win_len) {
                check_slice(&t_chars[start..start + win_len], &mut best_dist);
                if best_dist == 1 {
                    break;
                }
            }
        }
    }

    if best_dist <= max_dist {
        Some((170 - (best_dist as i32) * 45).max(30))
    } else {
        None
    }
}

/// Forgiving VS Code-style fuzzy matcher: handles exact, prefix, word-start, substring,
/// ordered subsequences, multi-token queries, and typing errors/transpositions.
pub fn fuzzy_match_score(query: &str, candidate: &str) -> Option<i32> {
    let trimmed = query.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Some(10);
    }

    if !trimmed.contains(char::is_whitespace) {
        return score_single_token(&trimmed, candidate);
    }

    let mut total = 0i32;
    for tok in trimmed.split_whitespace() {
        total += score_single_token(tok, candidate)?;
    }
    Some(total / 2 + 120)
}

/// Convenience boolean wrapper around [`fuzzy_match_score`].
pub fn fuzzy_matches(query: &str, candidate: &str) -> bool {
    fuzzy_match_score(query, candidate).is_some()
}

/// Scores how well `entry` matches `query`; returns `None` if no match.
pub fn score_palette_match(query: &str, entry: &PaletteEntry) -> Option<i32> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Some(10);
    }

    let mut best: Option<i32> = None;
    if let Some(s) = fuzzy_match_score(&q, &entry.title) {
        best = Some(s + 240);
    }
    if let Some(s) = fuzzy_match_score(&q, &entry.subtitle) {
        let weighted = s + 60;
        best = Some(best.map_or(weighted, |b| b.max(weighted)));
    }
    if let Some(s) = fuzzy_match_score(&q, &entry.category) {
        let weighted = s + 30;
        best = Some(best.map_or(weighted, |b| b.max(weighted)));
    }

    if q.contains(char::is_whitespace) {
        let combined = format!("{} {} {}", entry.title, entry.subtitle, entry.category);
        if let Some(s) = fuzzy_match_score(&q, &combined) {
            best = Some(best.map_or(s, |b| b.max(s)));
        }
    }

    best
}

/// Formats normalized keybinding hints (`cmd-shift-p`, `cmd-enter`) into platform-native glyphs.
pub fn format_shortcut(keys: &str) -> String {
    #[cfg(target_os = "macos")]
    {
        keys.split('+')
            .map(|p| {
                p.trim()
                    .replace("cmd-", "⌘")
                    .replace("ctrl-", "⌃")
                    .replace("alt-", "⌥")
                    .replace("shift-", "⇧")
                    .replace("cmd", "⌘")
                    .replace("ctrl", "⌃")
                    .replace("alt", "⌥")
                    .replace("shift", "⇧")
                    .replace("enter", "↵")
                    .replace("escape", "Esc")
                    .replace("tab", "⇥")
                    .to_uppercase()
            })
            .collect::<Vec<_>>()
            .join(" / ")
    }
    #[cfg(not(target_os = "macos"))]
    {
        keys.replace("cmd", "Ctrl")
            .replace("ctrl", "Ctrl")
            .replace("alt", "Alt")
            .replace("shift", "Shift")
            .replace("enter", "Enter")
            .replace('-', "+")
    }
}

#[derive(gpui::IntoElement)]
struct ShortcutBadge {
    keys: String,
    bg: gpui::Hsla,
    border: gpui::Hsla,
    fg: gpui::Hsla,
}

impl gpui::RenderOnce for ShortcutBadge {
    fn render(self, _window: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        use crate::ActiveTheme as _;
        div()
            .flex_shrink_0()
            .px_1p5()
            .py_0p5()
            .rounded(cx.theme().radius_xs())
            .bg(self.bg)
            .border_1()
            .border_color(self.border)
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(gpui::rems(0.82))
            .line_height(gpui::rems(1.05))
            .whitespace_nowrap()
            .text_color(self.fg)
            .child(format_shortcut(&self.keys))
    }
}

/// Renders a subtle shortcut badge element.
pub fn shortcut_badge(keys: &str, bg: gpui::Hsla, border: gpui::Hsla, fg: gpui::Hsla) -> impl IntoElement {
    ShortcutBadge {
        keys: keys.to_string(),
        bg,
        border,
        fg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_subsequence_and_prefix_ranking() {
        let exact = PaletteEntry::new("1", "Table", "orders", "main.orders");
        let sub = PaletteEntry::new("2", "Command", "Toggle Explorer Sidebar", "UI");
        assert!(score_palette_match("orders", &exact) > score_palette_match("ord", &sub));
        assert!(score_palette_match("tes", &sub).is_some());
        assert!(score_palette_match("zzz", &sub).is_none());
    }

    #[test]
    fn fuzzy_matcher_is_typo_tolerant() {
        let tbl = PaletteEntry::new("1", "Table", "customer_orders", "public.customer_orders");
        let pg = PaletteEntry::new("2", "Connection", "PostgreSQL Local", "localhost:5432");
        assert!(score_palette_match("ordrs", &tbl).is_some());
        assert!(score_palette_match("cusotmer", &tbl).is_some());
        assert!(score_palette_match("pub ordrs", &tbl).is_some());
        assert!(score_palette_match("porgres", &pg).is_some());
        assert!(fuzzy_matches("jetbrans", "JetBrains Mono"));
        assert!(fuzzy_matches("intrer", "Inter"));
    }
}
