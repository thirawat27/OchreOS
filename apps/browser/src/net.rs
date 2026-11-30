//! Fetching a page's document, on a loader thread. Nothing here uses `ui`
//! (its state belongs to the UI thread): results are typed, and the pages
//! shown for errors are written on the UI thread (`pages`).

use alloc::format;
use alloc::string::{String, ToString};

use crate::search;

/// How the current page was loaded (shown next to the address bar).
#[derive(Clone, Copy)]
pub enum Security {
    /// The start page or a local file.
    Local,
    /// Plain HTTP.
    Plain,
    /// HTTPS with a verified certificate (all the way to the final URL).
    Secure(rt::net::SessionInfo),
    /// HTTPS that failed (certificate or handshake problem): the error page is shown.
    Broken,
}

/// Why a document could not be fetched.
pub enum FetchError {
    BadUrl,
    TooManyRedirects,
    NoNetwork,
    TimedOut,
    Refused,
    /// The server speaks no TLS version or cipher we do (detail).
    Incompatible(String),
    /// Another TLS failure (detail).
    Tls(String),
    /// Another network error code.
    Net(isize),
    /// An HTTP error status with an empty body.
    Status(u32),
    /// A local file could not be read (error code).
    File(isize),
    Other(String),
}

pub enum FetchOutcome {
    Page {
        /// The URL that finally answered (after redirects).
        url: String,
        html: String,
        sec: Security,
        /// Google sent its no-JavaScript page: these are DuckDuckGo's results.
        google_fallback: bool,
    },
    CertError {
        url: String,
        kind: rt::net::TlsErrorKind,
        detail: String,
    },
    Failed {
        url: String,
        error: FetchError,
        sec: Security,
    },
    /// Not a page: saved to /home/Downloads (the path), or why it was not.
    Download {
        url: String,
        saved: Result<(String, usize), isize>,
    },
}

/// Where downloads go.
pub const DOWNLOADS: &str = "/home/Downloads";

/// Save a download under a name not taken yet; returns its path.
fn save_download(name: &str, data: &[u8]) -> Result<String, isize> {
    if !rt::fs::exists(DOWNLOADS) {
        rt::fs::mkdir(DOWNLOADS)?;
    }
    let taken: alloc::vec::Vec<String> = rt::fs::read_dir(DOWNLOADS)?.iter().map(|d| d.name().to_string()).collect();
    let path = format!("{}/{}", DOWNLOADS, browserdata::unique_name(&taken, name));
    rt::fs::write(&path, data)?;
    Ok(path)
}

/// Escape text for inclusion in generated HTML.
pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Resolve a link against the page URL.
pub fn resolve(base: &str, href: &str) -> String {
    let href = href.trim();
    if href.starts_with("http://") || href.starts_with("https://") || href.starts_with("about:") || href.starts_with("file:") {
        return href.to_string();
    }
    if href.starts_with("//") {
        let scheme = if base.starts_with("https://") { "https" } else { "http" };
        return format!("{}:{}", scheme, href);
    }
    if base.starts_with('/') || base.starts_with("file:") {
        let b = base.trim_start_matches("file://");
        let dir = &b[..b.rfind('/').unwrap_or(0)];
        return if href.starts_with('/') { href.to_string() } else { format!("{}/{}", dir, href) };
    }
    let (scheme_host, path) = match base.find("://") {
        Some(i) => match base[i + 3..].find('/') {
            Some(j) => (&base[..i + 3 + j], &base[i + 3 + j..]),
            None => (base, "/"),
        },
        None => (base, "/"),
    };
    if href.starts_with('/') {
        return format!("{}{}", scheme_host, href);
    }
    if href.starts_with('#') {
        return base.to_string();
    }
    let dir = &path[..path.rfind('/').map(|i| i + 1).unwrap_or(1)];
    format!("{}{}{}", scheme_host, dir, href)
}

/// Fetch the document for what was typed or clicked (`about:home` is not
/// fetched: the UI thread writes it).
pub fn fetch_document(url: &str) -> FetchOutcome {
    if url.starts_with('/') || url.starts_with("file://") {
        let p = url.trim_start_matches("file://");
        return match rt::fs::read(p) {
            Ok(d) => {
                let s = String::from_utf8_lossy(&d).into_owned();
                let html = if p.ends_with(".html") || p.ends_with(".htm") { s } else { format!("<pre>{}</pre>", esc(&s)) };
                FetchOutcome::Page { url: url.to_string(), html, sec: Security::Local, google_fallback: false }
            }
            Err(e) => FetchOutcome::Failed { url: url.to_string(), error: FetchError::File(e), sec: Security::Local },
        };
    }
    let u = search::to_url(url);
    let typed_scheme = url.trim().contains("://");
    let mut got = rt::http::get(&u);
    // A bare name was tried over HTTPS first: fall back to plain HTTP when the
    // site does not speak HTTPS at all (not on certificate errors).
    if !typed_scheme && let (Some(rest), Err(e)) = (u.strip_prefix("https://"), &got) {
        let no_https = matches!(e, rt::http::Error::Net(x) if *x == -abi::err::ECONNREFUSED)
            || matches!(e, rt::http::Error::Tls(t) if t.kind() == rt::net::TlsErrorKind::Incompatible);
        if no_https {
            got = rt::http::get(&format!("http://{}", rest));
        }
    }
    match got {
        Ok(r) if r.status < 400 && !browserdata::is_page(r.header("content-type"), r.header("content-disposition")) => {
            let name = browserdata::download_name(&r.url, r.header("content-disposition"), r.header("content-type"));
            let saved = save_download(&name, &r.body).map(|p| (p, r.body.len()));
            FetchOutcome::Download { url: r.url, saved }
        }
        Ok(r) => {
            let text = String::from_utf8_lossy(&r.body).into_owned();
            // Google sends clients without JavaScript a page with no results:
            // show the same search from DuckDuckGo's script-free HTML version.
            if let Some(q) = search::google_query(&r.url).or_else(|| search::google_query(&u))
                && search::needs_javascript(&text)
            {
                rt::println!("browser: google needs javascript, searching duckduckgo for {:?}", q);
                return match fetch_document(&search::fallback_url(&q)) {
                    FetchOutcome::Page { url, html, sec, .. } => FetchOutcome::Page { url, html, sec, google_fallback: true },
                    other => other,
                };
            }
            let is_html = r.header("content-type").is_some_and(|c| c.to_ascii_lowercase().contains("text/html")) || text.trim_start().starts_with('<');
            let sec = match r.secure {
                Some(info) => Security::Secure(info),
                None => Security::Plain,
            };
            if r.status >= 400 && text.trim().is_empty() {
                return FetchOutcome::Failed { url: r.url, error: FetchError::Status(r.status), sec };
            }
            let html = if is_html { text } else { format!("<pre>{}</pre>", esc(&text)) };
            FetchOutcome::Page { url: r.url, html, sec, google_fallback: false }
        }
        Err(e) => {
            rt::println!("browser: {}: {}", u, e);
            use rt::http::Error as E;
            let error = match &e {
                E::Tls(t) if t.kind().is_certificate() => {
                    return FetchOutcome::CertError { url: u, kind: t.kind(), detail: format!("{}", t) };
                }
                E::Tls(t) if t.kind() == rt::net::TlsErrorKind::Incompatible => FetchError::Incompatible(format!("{}", t)),
                E::Tls(t) => FetchError::Tls(format!("{}", t)),
                E::BadUrl => FetchError::BadUrl,
                E::TooManyRedirects => FetchError::TooManyRedirects,
                E::Net(x) if *x == -abi::err::ENOSYS || *x == -abi::err::ENODEV || *x == -abi::err::ENETDOWN => FetchError::NoNetwork,
                E::Net(x) if *x == -abi::err::ETIMEDOUT => FetchError::TimedOut,
                E::Net(x) if *x == -abi::err::ECONNREFUSED => FetchError::Refused,
                E::Net(x) => FetchError::Net(*x),
                other => FetchError::Other(format!("{}", other)),
            };
            let sec = if u.starts_with("https://") { Security::Broken } else { Security::Plain };
            FetchOutcome::Failed { url: u, error, sec }
        }
    }
}
