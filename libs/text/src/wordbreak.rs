//! Line-break opportunities. Thai has no spaces between words, so Thai runs
//! are segmented with a dictionary (maximal matching: fewest words, unknown
//! clusters penalised); other text breaks after spaces and hyphens.

use alloc::vec::Vec;

use crate::thai;

/// A sorted word list (one word per line in the source text).
pub struct Dict<'a> {
    words: Vec<&'a str>,
    max_chars: usize,
}

impl<'a> Dict<'a> {
    pub fn new(list: &'a str) -> Dict<'a> {
        let mut words: Vec<&str> = list.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
        words.sort_unstable();
        words.dedup();
        let max_chars = words.iter().map(|w| w.chars().count()).max().unwrap_or(1);
        Dict { words, max_chars }
    }
    pub fn len(&self) -> usize {
        self.words.len()
    }
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
    pub fn contains(&self, w: &str) -> bool {
        self.words.binary_search(&w).is_ok()
    }
}

/// End offsets (byte) of Thai character clusters starting at each cluster
/// boundary: positions where a break is structurally allowed.
fn cluster_ok(chars: &[(usize, char)], k: usize) -> bool {
    // A break before chars[k] is allowed unless chars[k] is a mark / trailing
    // vowel or chars[k-1] is a leading vowel.
    if k == 0 || k >= chars.len() {
        return true;
    }
    let c = chars[k].1;
    let p = chars[k - 1].1;
    if thai::is_mark(c) || matches!(c, '\u{0E30}' | '\u{0E32}' | '\u{0E33}' | '\u{0E45}' | '\u{0E46}' | '\u{0E2F}') {
        return false;
    }
    if thai::is_leading_vowel(p) {
        return false;
    }
    true
}

/// Segment a Thai run into words; returns byte offsets of word starts
/// (relative to `run`, excluding 0).
pub fn segment_thai(run: &str, dict: &Dict) -> Vec<usize> {
    let chars: Vec<(usize, char)> = run.char_indices().collect();
    let n = chars.len();
    let byte_at = |k: usize| if k < n { chars[k].0 } else { run.len() };
    // dp[k] = (cost, prev) for the best segmentation of chars[..k]
    const INF: u32 = u32::MAX / 2;
    let mut dp = alloc::vec![(INF, 0usize); n + 1];
    dp[0] = (0, 0);
    for i in 0..n {
        if dp[i].0 >= INF || !cluster_ok(&chars, i) {
            continue;
        }
        let mut matched = false;
        let max = dict.max_chars.min(n - i);
        for len in (1..=max).rev() {
            let j = i + len;
            if !cluster_ok(&chars, j) {
                continue;
            }
            let w = &run[byte_at(i)..byte_at(j)];
            if dict.contains(w) {
                matched = true;
                let c = dp[i].0 + 10;
                if c < dp[j].0 {
                    dp[j] = (c, i);
                }
            }
        }
        // Unknown: skip one cluster with a penalty.
        let mut j = i + 1;
        while j < n && !cluster_ok(&chars, j) {
            j += 1;
        }
        let c = dp[i].0 + if matched { 30 } else { 25 };
        if c < dp[j].0 {
            dp[j] = (c, i);
        }
    }
    // Backtrack, merging consecutive unknown clusters.
    let mut cuts = Vec::new();
    let mut k = n;
    while k > 0 {
        let p = dp[k].1;
        if p > 0 {
            cuts.push(byte_at(p));
        }
        k = p;
    }
    cuts.reverse();
    cuts
}

/// All break opportunities in `text` (byte offsets where a new line may start).
pub fn breaks(text: &str, dict: Option<&Dict>) -> Vec<usize> {
    let mut out = Vec::new();
    let mut run_start: Option<usize> = None;
    let mut prev: Option<char> = None;
    for (i, c) in text.char_indices() {
        let thai_c = thai::is_thai(c);
        if thai_c && run_start.is_none() {
            run_start = Some(i);
            if i > 0 && prev.is_some_and(|p| p != '(' && p != '"') {
                out.push(i);
            }
        }
        if !thai_c {
            if let Some(s) = run_start.take() {
                if let Some(d) = dict {
                    for b in segment_thai(&text[s..i], d) {
                        out.push(s + b);
                    }
                }
                if !c.is_whitespace() && !matches!(c, '.' | ',' | ')' | '!' | '?' | ':' | ';' | '"') {
                    out.push(i);
                }
            }
            if let Some(p) = prev {
                if (p == ' ' || p == '-' || p == '\t' || p == '/') && c != ' ' {
                    out.push(i);
                }
            }
        }
        prev = Some(c);
    }
    if let Some(s) = run_start {
        if let Some(d) = dict {
            for b in segment_thai(&text[s..], d) {
                out.push(s + b);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: &str = "ฉัน\nกิน\nข้าว\nกินข้าว\nแมว\nนอน\nบน\nโต๊ะ\nสวัสดี\nครับ\nภาษา\nไทย\n";

    fn words(s: &str) -> Vec<&str> {
        let d = Dict::new(WORDS);
        let mut out = Vec::new();
        let mut last = 0;
        for b in segment_thai(s, &d) {
            out.push(&s[last..b]);
            last = b;
        }
        out.push(&s[last..]);
        out
    }

    #[test]
    fn segments_known_words() {
        assert_eq!(words("แมวนอนบนโต๊ะ"), ["แมว", "นอน", "บน", "โต๊ะ"]);
        assert_eq!(words("สวัสดีครับ"), ["สวัสดี", "ครับ"]);
        assert_eq!(words("ภาษาไทย"), ["ภาษา", "ไทย"]);
    }

    #[test]
    fn prefers_fewer_words() {
        assert_eq!(words("ฉันกินข้าว"), ["ฉัน", "กินข้าว"]);
    }

    #[test]
    fn never_splits_clusters() {
        let d = Dict::new(WORDS);
        for b in segment_thai("ก่ำเปี๊ยะ", &d) {
            let rest = &"ก่ำเปี๊ยะ"[b..];
            let c = rest.chars().next().unwrap();
            assert!(!thai::is_mark(c), "break before mark at {}", b);
        }
    }

    #[test]
    fn mixed_text() {
        let d = Dict::new(WORDS);
        let t = "Hello สวัสดีครับ world";
        let b = breaks(t, Some(&d));
        assert!(b.contains(&t.find("สวัสดี").unwrap()));
        assert!(b.contains(&t.find("ครับ").unwrap()));
        assert!(b.contains(&t.find("world").unwrap()));
    }
}
