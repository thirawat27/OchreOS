//! The Browser's own data: history, bookmarks, what to suggest while an
//! address is typed, and what to call a downloaded file.
//!
//! History and bookmarks are stored one record per line, fields separated
//! by tabs; tabs, newlines and backslashes inside fields are escaped
//! (`\t`, `\n`, `\\`). Lines that do not parse are skipped.
#![no_std]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Most history entries kept (the least recently visited go first).
pub const HISTORY_MAX: usize = 2000;
/// Most bookmarks kept.
pub const BOOKMARKS_MAX: usize = 1000;
/// Longest URL stored (bytes); longer ones are not recorded.
pub const URL_MAX: usize = 4096;
/// Longest title stored (characters); longer ones are cut.
pub const TITLE_MAX: usize = 300;

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\t' => o.push_str("\\t"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            c => o.push(c),
        }
    }
    o
}

fn unescape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('t') => o.push('\t'),
            Some('n') => o.push('\n'),
            Some('r') => o.push('\r'),
            Some(other) => o.push(other),
            None => {}
        }
    }
    o
}

fn clean_title(t: &str) -> String {
    t.chars().take(TITLE_MAX).collect()
}

/// A URL worth storing: not empty, not too long, no control characters.
fn storable(url: &str) -> bool {
    !url.is_empty() && url.len() <= URL_MAX && !url.chars().any(char::is_control)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    pub url: String,
    pub title: String,
    pub visits: u32,
    /// When it was last visited (seconds).
    pub last: u64,
}

/// Visited pages, most recent last.
#[derive(Clone, Debug, Default)]
pub struct History {
    pub entries: Vec<Visit>,
}

impl History {
    pub fn parse(text: &str) -> History {
        let entries = text
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                let [url, title, visits, last] = f[..] else { return None };
                let url = unescape(url);
                storable(&url).then_some(())?;
                Some(Visit { url, title: clean_title(&unescape(title)), visits: visits.parse().ok()?, last: last.parse().ok()? })
            })
            .take(HISTORY_MAX)
            .collect();
        History { entries }
    }

    pub fn serialize(&self) -> String {
        self.entries.iter().map(|v| format!("{}\t{}\t{}\t{}\n", escape(&v.url), escape(&v.title), v.visits, v.last)).collect()
    }

    /// A visit to `url` now: it becomes the most recent entry.
    pub fn record(&mut self, url: &str, title: &str, now: u64) {
        if !storable(url) {
            return;
        }
        let visits = match self.entries.iter().position(|v| v.url == url) {
            Some(i) => self.entries.remove(i).visits.saturating_add(1),
            None => 1,
        };
        self.entries.push(Visit { url: url.to_string(), title: clean_title(title), visits, last: now });
        if self.entries.len() > HISTORY_MAX {
            let extra = self.entries.len() - HISTORY_MAX;
            self.entries.drain(..extra);
        }
    }

    pub fn remove(&mut self, url: &str) {
        self.entries.retain(|v| v.url != url);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// The `n` most recent entries, newest first.
    pub fn recent(&self, n: usize) -> Vec<&Visit> {
        self.entries.iter().rev().take(n).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    pub added: u64,
}

/// Saved pages, in the order they were added.
#[derive(Clone, Debug, Default)]
pub struct Bookmarks {
    pub items: Vec<Bookmark>,
}

impl Bookmarks {
    pub fn parse(text: &str) -> Bookmarks {
        let items = text
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                let [url, title, added] = f[..] else { return None };
                let url = unescape(url);
                storable(&url).then_some(())?;
                Some(Bookmark { url, title: clean_title(&unescape(title)), added: added.parse().ok()? })
            })
            .take(BOOKMARKS_MAX)
            .collect();
        Bookmarks { items }
    }

    pub fn serialize(&self) -> String {
        self.items.iter().map(|b| format!("{}\t{}\t{}\n", escape(&b.url), escape(&b.title), b.added)).collect()
    }

    pub fn contains(&self, url: &str) -> bool {
        self.items.iter().any(|b| b.url == url)
    }

    /// Add `url`, or remove it if it is there. Returns whether it is now a bookmark.
    pub fn toggle(&mut self, url: &str, title: &str, now: u64) -> bool {
        if self.contains(url) {
            self.remove(url);
            return false;
        }
        if !storable(url) || self.items.len() >= BOOKMARKS_MAX {
            return false;
        }
        self.items.push(Bookmark { url: url.to_string(), title: clean_title(title), added: now });
        true
    }

    pub fn remove(&mut self, url: &str) {
        self.items.retain(|b| b.url != url);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub url: String,
    pub title: String,
    pub bookmarked: bool,
}

/// The URL without its scheme and `www.`.
fn bare(url: &str) -> &str {
    let u = url.split_once("://").map_or(url, |(_, r)| r);
    u.strip_prefix("www.").unwrap_or(u)
}

/// How well an entry matches the query's (lowercase) words: 3 when its
/// host starts with the query, 1 when its URL or title holds every word, 0
/// otherwise.
fn score(query: &str, words: &[&str], url: &str, title: &str) -> u32 {
    let u = url.to_lowercase();
    if bare(&u).starts_with(query) {
        return 3;
    }
    let t = title.to_lowercase();
    if words.iter().all(|w| u.contains(w) || t.contains(w)) { 1 } else { 0 }
}

/// What to offer under the address bar for `query`: at most `max`
/// matches from bookmarks and history, best first.
pub fn suggest(query: &str, h: &History, b: &Bookmarks, max: usize) -> Vec<Suggestion> {
    let q = query.trim().to_lowercase();
    if q.is_empty() || max == 0 {
        return Vec::new();
    }
    let words: Vec<&str> = q.split_whitespace().collect();
    // (score, visits, last, suggestion)
    let mut found: Vec<(u32, u32, u64, Suggestion)> = Vec::new();
    for v in &h.entries {
        let s = score(&q, &words, &v.url, &v.title);
        if s > 0 {
            found.push((s, v.visits, v.last, Suggestion { url: v.url.clone(), title: v.title.clone(), bookmarked: false }));
        }
    }
    for bm in &b.items {
        let s = score(&q, &words, &bm.url, &bm.title);
        if s == 0 {
            continue;
        }
        match found.iter_mut().find(|f| f.3.url == bm.url) {
            Some(f) => {
                f.0 += 1;
                f.3.bookmarked = true;
            }
            None => found.push((s + 1, 0, bm.added, Suggestion { url: bm.url.clone(), title: bm.title.clone(), bookmarked: true })),
        }
    }
    found.sort_by_key(|f| core::cmp::Reverse((f.0, f.1, f.2)));
    found.into_iter().take(max).map(|f| f.3).collect()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(core::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("x"), 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The file name inside a `Content-Disposition` value, if any.
fn disposition_name(cd: &str) -> Option<String> {
    cd.split(';').map(str::trim).find_map(|p| {
        let (k, v) = p.split_once('=')?;
        k.trim().eq_ignore_ascii_case("filename").then(|| v.trim().trim_matches('"').to_string())
    })
}

/// A file name that cannot leave its folder: the last path part, without
/// control characters and leading dots.
fn clean_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let s: String = last.chars().filter(|c| !c.is_control()).collect();
    s.trim().trim_start_matches('.').trim().to_string()
}

fn extension_for(content_type: &str) -> Option<&'static str> {
    let t = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    Some(match t.as_str() {
        "application/zip" => "zip",
        "application/pdf" => "pdf",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/x-tar" => "tar",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/bmp" => "bmp",
        "audio/wav" | "audio/x-wav" => "wav",
        "application/json" => "json",
        "text/csv" => "csv",
        _ => return None,
    })
}

/// What to call a download: the server's name, else the URL's last path
/// part (percent-decoded), else "download"; an extension from the content
/// type when the name has none.
pub fn download_name(url: &str, content_disposition: Option<&str>, content_type: Option<&str>) -> String {
    let from_url = || {
        let path = url.split(['?', '#']).next().unwrap_or("");
        let path = path.split_once("://").map_or(path, |(_, r)| r);
        let last = path.split_once('/').map_or("", |(_, p)| p).rsplit('/').next().unwrap_or("");
        clean_name(&percent_decode(last))
    };
    let mut name = content_disposition.and_then(disposition_name).map(|n| clean_name(&n)).filter(|n| !n.is_empty()).unwrap_or_else(from_url);
    if name.is_empty() {
        name = String::from("download");
    }
    if !name.contains('.')
        && let Some(ext) = content_type.and_then(extension_for)
    {
        name = format!("{name}.{ext}");
    }
    name
}

/// `name`, or `name (1).ext`, `name (2).ext`, ... — the first not in `taken`.
pub fn unique_name(taken: &[String], name: &str) -> String {
    if !taken.iter().any(|t| t == name) {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.').filter(|&i| i > 0) {
        Some(i) => (&name[..i], &name[i..]),
        None => (name, ""),
    };
    (1..).map(|n| format!("{stem} ({n}){ext}")).find(|c| !taken.iter().any(|t| t == c)).unwrap_or_else(|| name.to_string())
}

/// Whether a response is shown as a page (else it is downloaded).
pub fn is_page(content_type: Option<&str>, content_disposition: Option<&str>) -> bool {
    if content_disposition.is_some_and(|d| d.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case("attachment")) {
        return false;
    }
    let Some(t) = content_type else { return true };
    let t = t.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    t.is_empty() || t.starts_with("text/") || t == "application/xhtml+xml" || t == "application/xml"
}
