//! What the address bar means: an address or a web search.
//!
//! Search goes to Google. Google answers clients without JavaScript with an
//! "enable JavaScript" page instead of results, so such an answer is replaced
//! by the same query on DuckDuckGo's HTML version, which needs no script.
//! DuckDuckGo wraps every result link in a redirect (`/l/?uddg=<target>`);
//! [`unwrap_redirect`] turns those back into the real address.
//!
//! Pure string code (no system calls), so it is tested on the host:
//! `rustc --edition 2024 --test apps/browser/src/search.rs -o build/search-test && build/search-test`

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const GOOGLE: &str = "https://www.google.com/search?q=";
pub const DDG_HTML: &str = "https://html.duckduckgo.com/html/?q=";

/// Percent-encode a query string component (spaces become `+`).
pub fn encode(s: &str) -> String {
    let mut o = String::with_capacity(s.len() * 3);
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o.push_str(&format!("%{:02X}", b)),
        }
    }
    o
}

/// Decode `%XX` escapes and `+` (as space). Invalid escapes are kept as they are;
/// bytes that do not form UTF-8 are replaced.
pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut o: Vec<u8> = Vec::with_capacity(b.len());
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => o.push(b' '),
            b'%' if i + 2 < b.len() => match (hex(b[i + 1]), hex(b[i + 2])) {
                (Some(h), Some(l)) => {
                    o.push(h << 4 | l);
                    i += 2;
                }
                _ => o.push(b'%'),
            },
            c => o.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&o).into_owned()
}

/// True for a host that is an IP address or `localhost` (served over plain HTTP by default).
fn is_local_host(host: &str) -> bool {
    let h = host.split(':').next().unwrap_or("");
    h == "localhost" || (!h.is_empty() && h.bytes().all(|c| c.is_ascii_digit() || c == b'.')) || host.starts_with('[')
}

/// What typing `input` in the address bar opens: an address as typed, an address
/// with `https://` (or `http://` for IP addresses and localhost) added, or a search.
pub fn to_url(input: &str) -> String {
    let t = input.trim();
    if t.is_empty() {
        return String::new();
    }
    if t.contains("://") || t.starts_with("about:") || t.starts_with("file:") || t.starts_with('/') {
        return t.to_string();
    }
    let host = t.split('/').next().unwrap_or("");
    let looks_like_address =
        !t.contains(char::is_whitespace) && !host.is_empty() && (is_local_host(host) || (host.contains('.') && !host.starts_with('.') && !host.ends_with('.')));
    if looks_like_address {
        let scheme = if is_local_host(host) { "http" } else { "https" };
        return format!("{}://{}", scheme, t);
    }
    format!("{}{}", GOOGLE, encode(t))
}

/// The value of query parameter `name` in `url`, decoded.
pub fn query_param(url: &str, name: &str) -> Option<String> {
    let q = url.split_once('?')?.1;
    let q = q.split('#').next().unwrap_or(q);
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == name).then(|| decode(v))
    })
}

/// A Google search URL: the query, if `url` is one.
pub fn google_query(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://www.google.com/search?").or_else(|| url.strip_prefix("https://google.com/search?"))?;
    query_param(&format!("x?{}", rest), "q")
}

/// Google's page for clients without JavaScript (no results in it).
pub fn needs_javascript(body: &str) -> bool {
    body.contains("/httpservice/retry/enablejs") || (body.contains("enablejs") && body.contains("noscript"))
}

/// The DuckDuckGo HTML search for `query`.
pub fn fallback_url(query: &str) -> String {
    format!("{}{}", DDG_HTML, encode(query))
}

/// DuckDuckGo result links (`//duckduckgo.com/l/?uddg=...`) as the real address.
pub fn unwrap_redirect(href: &str) -> Option<String> {
    let h = href.trim();
    let h = h.strip_prefix("https:").or_else(|| h.strip_prefix("http:")).unwrap_or(h);
    if !(h.starts_with("//duckduckgo.com/l/?") || h.starts_with("//html.duckduckgo.com/l/?")) {
        return None;
    }
    let target = query_param(h, "uddg")?;
    (target.starts_with("http://") || target.starts_with("https://")).then_some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_get_a_scheme() {
        assert_eq!(to_url("example.com"), "https://example.com");
        assert_eq!(to_url("  www.wikipedia.org/wiki/Rust "), "https://www.wikipedia.org/wiki/Rust");
        assert_eq!(to_url("10.0.2.2:8000/"), "http://10.0.2.2:8000/");
        assert_eq!(to_url("localhost:8080"), "http://localhost:8080");
        assert_eq!(to_url("http://example.com/"), "http://example.com/");
        assert_eq!(to_url("about:home"), "about:home");
        assert_eq!(to_url("/home/a.html"), "/home/a.html");
    }

    #[test]
    fn words_are_a_google_search() {
        assert_eq!(to_url("hello world"), "https://www.google.com/search?q=hello+world");
        assert_eq!(to_url("rust"), "https://www.google.com/search?q=rust");
        assert_eq!(to_url("a&b=c?"), "https://www.google.com/search?q=a%26b%3Dc%3F");
        assert_eq!(to_url("example.com is down"), "https://www.google.com/search?q=example.com+is+down");
        assert_eq!(to_url(".com"), "https://www.google.com/search?q=.com");
        assert_eq!(to_url("สวัสดี"), "https://www.google.com/search?q=%E0%B8%AA%E0%B8%A7%E0%B8%B1%E0%B8%AA%E0%B8%94%E0%B8%B5");
        assert_eq!(to_url("   "), "");
    }

    #[test]
    fn encode_decode_round_trip() {
        for s in ["hello world", "a&b=c?d#e", "สวัสดี ครับ", "100% +plus", ""] {
            assert_eq!(decode(&encode(s)), s);
        }
        assert_eq!(decode("50%"), "50%");
        assert_eq!(decode("%zz%4"), "%zz%4");
        assert_eq!(decode("%41%42"), "AB");
    }

    #[test]
    fn google_query_and_fallback() {
        assert_eq!(google_query("https://www.google.com/search?q=hello+world&hl=en").as_deref(), Some("hello world"));
        assert_eq!(google_query("https://example.com/search?q=x"), None);
        assert_eq!(fallback_url("hello world"), "https://html.duckduckgo.com/html/?q=hello+world");
        assert!(needs_javascript("<a href=\"/httpservice/retry/enablejs?sei=1\">"));
        assert!(!needs_javascript("<html><body>results</body></html>"));
    }

    #[test]
    fn duckduckgo_links_unwrapped() {
        assert_eq!(unwrap_redirect("//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.rust-lang.org%2F&rut=abc").as_deref(), Some("https://www.rust-lang.org/"));
        assert_eq!(unwrap_redirect("https://duckduckgo.com/l/?uddg=https%3A%2F%2Fa.b%2F").as_deref(), Some("https://a.b/"));
        assert_eq!(unwrap_redirect("//duckduckgo.com/l/?uddg=javascript%3Aalert(1)"), None);
        assert_eq!(unwrap_redirect("https://example.com/"), None);
    }
}
