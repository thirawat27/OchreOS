//! HTTP/1.1 client over TCP or TLS: `http://` and `https://` GET requests with redirects,
//! `Content-Length`, chunked transfer encoding and gzip.
//!
//! ```ignore
//! let r = rt::http::get("https://example.com/")?;
//! if r.secure.is_some() { /* verified TLS all the way to the final URL */ }
//! ```
//!
//! HTTPS certificates are always verified (see [`crate::net::tls_config`]); a failure is
//! reported as [`Error::Tls`], and [`Error::tls_kind`] tells certificate problems apart.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use crate::net::{self, SessionInfo, TcpStream, TlsConnectError, TlsStream};

/// Largest response body accepted (after decompression).
pub const MAX_BODY: usize = 16 << 20;
/// Largest response header block accepted.
const MAX_HEAD: usize = 64 * 1024;
/// Redirects followed before giving up.
const MAX_REDIRECTS: usize = 8;

/// A completed response.
pub struct Response {
    /// The URL that finally answered (after redirects).
    pub url: String,
    /// Status code, e.g. 200.
    pub status: u32,
    /// The status line and header lines, as received.
    pub head: String,
    /// The body, with transfer and content encodings removed.
    pub body: Vec<u8>,
    /// For HTTPS: the TLS parameters of the final connection. `None` for plain HTTP.
    pub secure: Option<SessionInfo>,
}

impl Response {
    /// The value of the first header called `name` (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.head, name)
    }
}

/// Why a request failed.
#[derive(Debug)]
pub enum Error {
    /// The URL is not a valid `http://` or `https://` URL.
    BadUrl,
    /// Name resolution, connection or transfer failed (negative error code).
    Net(isize),
    /// The TLS handshake or connection failed.
    Tls(tls::Error),
    /// The server's response could not be understood.
    BadResponse(&'static str),
    /// The response is larger than [`MAX_BODY`].
    TooLarge,
    /// More than [`MAX_REDIRECTS`] redirects.
    TooManyRedirects,
}

impl Error {
    /// For TLS failures, what kind (certificate problems are `kind.is_certificate()`).
    pub fn tls_kind(&self) -> Option<tls::ErrorKind> {
        match self {
            Error::Tls(e) => Some(e.kind()),
            _ => None,
        }
    }

    /// A negative error code for callers that only deal in codes.
    pub fn code(&self) -> isize {
        match self {
            Error::Net(e) => *e,
            Error::Tls(tls::Error::Io(e)) => *e,
            Error::BadUrl => -abi::err::EINVAL,
            Error::TooLarge => -abi::err::E2BIG,
            _ => -abi::err::EIO,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BadUrl => f.write_str("invalid URL (use http:// or https://)"),
            Error::Net(e) => f.write_str(abi::err::name(*e)),
            Error::Tls(e) => write!(f, "{e}"),
            Error::BadResponse(why) => write!(f, "bad response from server: {why}"),
            Error::TooLarge => f.write_str("response too large"),
            Error::TooManyRedirects => f.write_str("too many redirects"),
        }
    }
}

impl From<TlsConnectError> for Error {
    fn from(e: TlsConnectError) -> Error {
        match e {
            TlsConnectError::Net(c) => Error::Net(c),
            TlsConnectError::Tls(t) => Error::Tls(t),
        }
    }
}

/// The parts of an `http(s)://` URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub https: bool,
    /// Lower-case host name or IPv4 address.
    pub host: String,
    pub port: u16,
    /// Path and query, starting with `/` (the fragment is dropped).
    pub path: String,
}

impl Url {
    /// Parse an absolute URL. A URL without a scheme is taken as `http://`.
    ///
    /// As in the WHATWG URL standard, tabs and line breaks are removed (an
    /// `href` attribute may be split over lines), and spaces, other control
    /// characters and non-ASCII characters in the path are percent-encoded.
    /// The path goes into the request line as it is, so a raw space or CRLF
    /// would end the line early and let the rest be read as more headers.
    pub fn parse(s: &str) -> Option<Url> {
        let cleaned: String = s.trim().chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
        let s = cleaned.as_str();
        let (https, rest) = if let Some(r) = strip_prefix_ci(s, "https://") {
            (true, r)
        } else if let Some(r) = strip_prefix_ci(s, "http://") {
            (false, r)
        } else if s.contains("://") {
            return None;
        } else {
            (false, s)
        };
        let rest = rest.split('#').next().unwrap_or("");
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(end);
        // Drop any "user:password@".
        let hostport = authority.rsplit('@').next().unwrap_or("");
        let default = if https { 443 } else { 80 };
        // `host`, `host:port`, `[v6]` or `[v6]:port`.
        let port_of = |p: Option<&str>| match p {
            None | Some("") => Some(default),
            Some(p) => p.parse().ok(),
        };
        let (host, port) = if let Some((h, rest)) = hostport.strip_prefix('[').and_then(|h| h.split_once(']')) {
            net::parse_ip6(h)?;
            (h, port_of(rest.strip_prefix(':'))?)
        } else {
            let (h, p) = match hostport.rfind(':') {
                Some(i) => (&hostport[..i], Some(&hostport[i + 1..])),
                None => (hostport, None),
            };
            if h.is_empty() || !h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_') {
                return None;
            }
            (h, port_of(p)?)
        };
        let path = if path.is_empty() {
            "/".to_string()
        } else if path.starts_with('?') {
            format!("/{}", encode_path(path))
        } else {
            encode_path(path)
        };
        Some(Url { https, host: host.to_ascii_lowercase(), port, path })
    }

    fn default_port(&self) -> bool {
        self.port == if self.https { 443 } else { 80 }
    }

    /// `host` or `host:port` (as sent in the `Host` header).
    pub fn authority(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if self.default_port() { host } else { format!("{}:{}", host, self.port) }
    }

    /// Resolve a link or `Location` value against this URL.
    pub fn join(&self, href: &str) -> Option<Url> {
        let href = href.trim();
        if href.contains("://") {
            return Url::parse(href);
        }
        let scheme = if self.https { "https" } else { "http" };
        if let Some(rest) = href.strip_prefix("//") {
            return Url::parse(&format!("{scheme}://{rest}"));
        }
        let path = if href.starts_with('/') {
            href.to_string()
        } else if href.starts_with('?') {
            let base = self.path.split('?').next().unwrap_or("/");
            format!("{base}{href}")
        } else {
            let base = self.path.split('?').next().unwrap_or("/");
            let dir = &base[..base.rfind('/').map(|i| i + 1).unwrap_or(0)];
            format!("{dir}{href}")
        };
        Url::parse(&format!("{scheme}://{}{}", self.authority(), path))
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}{}", if self.https { "https" } else { "http" }, self.authority(), self.path)
    }
}

/// `path` with every byte that may not appear in a request line (controls,
/// space, DEL, non-ASCII) percent-encoded; `%` sequences already there are kept.
fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for &b in path.as_bytes() {
        if b <= b' ' || b >= 0x7f {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push(b as char);
        }
    }
    out
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    (s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix)).then(|| &s[prefix.len()..])
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// GET `url`, following up to eight redirects (including from `http://` to `https://`).
/// Any status code is a successful response; check [`Response::status`].
pub fn get(url: &str) -> Result<Response, Error> {
    let mut u = Url::parse(url).ok_or(Error::BadUrl)?;
    for _ in 0..=MAX_REDIRECTS {
        let r = get_once(&u)?;
        if matches!(r.status, 301 | 302 | 303 | 307 | 308)
            && let Some(next) = r.header("location").and_then(|l| u.join(l))
        {
            u = next;
            continue;
        }
        return Ok(r);
    }
    Err(Error::TooManyRedirects)
}

/// One GET request, without following redirects.
pub fn get_once(u: &Url) -> Result<Response, Error> {
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: Ochre/{} (Ochre OS)\r\nAccept: */*\r\n\
         Accept-Encoding: gzip\r\nConnection: close\r\n\r\n",
        u.path,
        u.authority(),
        abi::VERSION
    );
    // A request made right after boot should not fail just because DHCP is still running.
    net::wait_for_address(15_000);
    let (conn, secure) = if u.https {
        let mut s = net::tls_connect(&u.host, u.port)?;
        s.write_all(req.as_bytes()).map_err(Error::Tls)?;
        let info = s.info();
        (Conn::Tls(alloc::boxed::Box::new(s)), Some(info))
    } else {
        let ip = net::resolve_any(&u.host).map_err(Error::Net)?;
        let s = TcpStream::connect_addr(ip, u.port).map_err(Error::Net)?;
        s.send_all(req.as_bytes()).map_err(Error::Net)?;
        (Conn::Plain(s), None)
    };
    let mut r = Reader { conn, buf: vec![0; 16 * 1024], pos: 0, len: 0 };
    let (status, head) = read_head(&mut r)?;
    let mut body = read_body(&mut r, status, &head)?;
    if let Conn::Tls(s) = &mut r.conn {
        s.close();
    }
    if header(&head, "content-encoding").is_some_and(|v| v.eq_ignore_ascii_case("gzip")) {
        body = gunzip(&body)?;
    }
    Ok(Response { url: u.to_string(), status, head, body, secure })
}

/// The connection a response is read from.
enum Conn {
    Plain(TcpStream),
    Tls(alloc::boxed::Box<TlsStream>),
}

/// A buffered reader over a connection (`buf[pos..len]` is unread).
struct Reader {
    conn: Conn,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
}

impl Reader {
    /// Read more bytes into the buffer; false at the end of the stream.
    fn fill(&mut self) -> Result<bool, Error> {
        if self.pos == self.len {
            self.pos = 0;
            self.len = 0;
        }
        if self.len == self.buf.len() {
            self.buf.copy_within(self.pos..self.len, 0);
            self.len -= self.pos;
            self.pos = 0;
        }
        let dst = &mut self.buf[self.len..];
        let n = match &mut self.conn {
            Conn::Plain(s) => s.recv(dst).map_err(Error::Net)?,
            Conn::Tls(s) => s.read(dst).map_err(Error::Tls)?,
        };
        self.len += n;
        Ok(n > 0)
    }

    /// One line without its CRLF (or LF); `None` at the end of the stream.
    fn line(&mut self, limit: usize) -> Result<Option<String>, Error> {
        let mut out = Vec::new();
        loop {
            if let Some(i) = self.buf[self.pos..self.len].iter().position(|&b| b == b'\n') {
                out.extend_from_slice(&self.buf[self.pos..self.pos + i]);
                self.pos += i + 1;
                if out.last() == Some(&b'\r') {
                    out.pop();
                }
                return Ok(Some(String::from_utf8_lossy(&out).into_owned()));
            }
            out.extend_from_slice(&self.buf[self.pos..self.len]);
            self.pos = self.len;
            if out.len() > limit {
                return Err(Error::BadResponse("header line too long"));
            }
            if !self.fill()? {
                return Ok((!out.is_empty()).then(|| String::from_utf8_lossy(&out).into_owned()));
            }
        }
    }

    /// Append up to `n` bytes to `out`; returns how many were appended (less at end of stream).
    fn take(&mut self, mut n: usize, out: &mut Vec<u8>) -> Result<usize, Error> {
        let mut got = 0;
        while n > 0 {
            if self.pos == self.len && !self.fill()? {
                break;
            }
            let k = n.min(self.len - self.pos);
            out.extend_from_slice(&self.buf[self.pos..self.pos + k]);
            self.pos += k;
            n -= k;
            got += k;
        }
        Ok(got)
    }
}

/// Read the status line and headers (skipping `100 Continue` responses).
fn read_head(r: &mut Reader) -> Result<(u32, String), Error> {
    loop {
        let mut head = String::new();
        let status_line = r.line(MAX_HEAD)?.ok_or(Error::BadResponse("connection closed before a response"))?;
        if !status_line.starts_with("HTTP/") {
            return Err(Error::BadResponse("not an HTTP response"));
        }
        let status: u32 = status_line.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or(Error::BadResponse("bad status line"))?;
        head.push_str(&status_line);
        head.push_str("\r\n");
        loop {
            let l = r.line(MAX_HEAD)?.ok_or(Error::BadResponse("connection closed in the headers"))?;
            if l.is_empty() {
                break;
            }
            head.push_str(&l);
            head.push_str("\r\n");
            if head.len() > MAX_HEAD {
                return Err(Error::BadResponse("headers too long"));
            }
        }
        if (100..200).contains(&status) {
            continue;
        }
        return Ok((status, head));
    }
}

/// Read the body as framed by the headers.
fn read_body(r: &mut Reader, status: u32, head: &str) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    if status == 204 || status == 304 {
        return Ok(body);
    }
    let chunked = header(head, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    if chunked {
        loop {
            let line = r.line(1024)?.ok_or(Error::BadResponse("connection closed in a chunked body"))?;
            let size = line.split(';').next().unwrap_or("").trim();
            let n = usize::from_str_radix(size, 16).map_err(|_| Error::BadResponse("bad chunk size"))?;
            if n == 0 {
                // Trailers, up to the empty line (or the end of the stream).
                while let Some(l) = r.line(MAX_HEAD)? {
                    if l.is_empty() {
                        break;
                    }
                }
                return Ok(body);
            }
            // `n` comes from the server: compare without adding, so a huge
            // chunk size cannot wrap around the limit.
            if n > MAX_BODY - body.len() {
                return Err(Error::TooLarge);
            }
            if r.take(n, &mut body)? < n {
                return Err(Error::BadResponse("connection closed in a chunked body"));
            }
            r.line(2)?; // the CRLF after the chunk data
        }
    }
    if let Some(len) = header(head, "content-length") {
        let n: usize = len.parse().map_err(|_| Error::BadResponse("bad Content-Length"))?;
        if n > MAX_BODY {
            return Err(Error::TooLarge);
        }
        body.reserve(n);
        if r.take(n, &mut body)? < n {
            return Err(Error::BadResponse("connection closed before the whole page arrived"));
        }
        return Ok(body);
    }
    // No framing: the body ends with the connection.
    loop {
        let got = r.take(64 * 1024, &mut body)?;
        if body.len() > MAX_BODY {
            return Err(Error::TooLarge);
        }
        if got == 0 {
            return Ok(body);
        }
    }
}

/// Decompress a gzip (RFC 1952) member.
fn gunzip(data: &[u8]) -> Result<Vec<u8>, Error> {
    const BAD: Error = Error::BadResponse("bad gzip data");
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b || data[2] != 8 {
        return Err(BAD);
    }
    let flags = data[3];
    let mut i = 10;
    if flags & 4 != 0 {
        // FEXTRA
        let n = *data.get(i).ok_or(BAD)? as usize | (*data.get(i + 1).ok_or(BAD)? as usize) << 8;
        i += 2 + n;
    }
    for bit in [8u8, 16] {
        // FNAME, FCOMMENT: zero-terminated strings
        if flags & bit != 0 {
            i += data.get(i..).and_then(|d| d.iter().position(|&b| b == 0)).ok_or(BAD)? + 1;
        }
    }
    if flags & 2 != 0 {
        i += 2; // FHCRC
    }
    let deflate = data.get(i..).ok_or(BAD)?;
    miniz_oxide::inflate::decompress_to_vec_with_limit(deflate, MAX_BODY).map_err(|e| match e.status {
        miniz_oxide::inflate::TINFLStatus::HasMoreOutput => Error::TooLarge,
        _ => BAD,
    })
}
