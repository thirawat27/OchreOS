//! Networking: TCP/UDP sockets, DNS, ping (IPv4 and IPv6), TLS client streams.
//!
//! HTTP and HTTPS requests are in [`crate::http`].

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

pub use tls::{ErrorKind as TlsErrorKind, SessionInfo};

use crate::sys::{self, call1, call3, call4, check};
use abi::{NetInfo, NetInfo6};

/// An IPv4 or IPv6 address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Addr {
    V4([u8; 4]),
    V6([u8; 16]),
}

impl Addr {
    /// Parse a dotted quad or an IPv6 address (optionally in brackets).
    pub fn parse(s: &str) -> Option<Addr> {
        parse_ip(s).map(Addr::V4).or_else(|| parse_ip6(s).map(Addr::V6))
    }
}

impl core::fmt::Display for Addr {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match *self {
            Addr::V4(a) => f.write_str(&fmt_ip(a)),
            Addr::V6(a) => f.write_str(&fmt_ip6(a)),
        }
    }
}

/// Resolve a host name or address literal to an IPv4 or IPv6 address:
/// the name's A record, else its AAAA record.
pub fn resolve_any(host: &str) -> Result<Addr, isize> {
    if let Some(a) = Addr::parse(host) {
        return Ok(a);
    }
    let mut out = [0u8; 16];
    let fam = check(call4(sys::RESOLVE, host.as_ptr() as usize, host.len(), out.as_mut_ptr() as usize, abi::sock::RESOLVE_ANY))?;
    if fam == 6 { Ok(Addr::V6(out)) } else { Ok(Addr::V4([out[0], out[1], out[2], out[3]])) }
}

/// Parse an IPv6 address such as `fec0::2` or `[fe80::1]`.
pub fn parse_ip6(s: &str) -> Option<[u8; 16]> {
    let s = s.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(s);
    s.parse::<core::net::Ipv6Addr>().ok().map(|a| a.octets())
}

/// Format an IPv6 address in its shortest form (RFC 5952).
pub fn fmt_ip6(ip: [u8; 16]) -> String {
    alloc::format!("{}", core::net::Ipv6Addr::from(ip))
}

pub struct TcpStream {
    fd: usize,
}

pub fn resolve(host: &str) -> Result<[u8; 4], isize> {
    if let Some(ip) = parse_ip(host) {
        return Ok(ip);
    }
    let mut ip = [0u8; 4];
    check(call3(sys::RESOLVE, host.as_ptr() as usize, host.len(), ip.as_mut_ptr() as usize)).map(|_| ip)
}

pub fn parse_ip(s: &str) -> Option<[u8; 4]> {
    let p: Vec<&str> = s.split('.').collect();
    if p.len() != 4 {
        return None;
    }
    let mut ip = [0u8; 4];
    for i in 0..4 {
        ip[i] = p[i].parse().ok()?;
    }
    Some(ip)
}

impl TcpStream {
    /// The socket's descriptor (for `fs::poll`).
    pub fn fd(&self) -> usize {
        self.fd
    }
    pub fn connect(ip: [u8; 4], port: u16) -> Result<TcpStream, isize> {
        let fd = check(call1(sys::SOCKET, abi::sock::TCP))?;
        let s = TcpStream { fd };
        check(call3(sys::CONNECT, fd, u32::from_be_bytes(ip) as usize, port as usize))?;
        Ok(s)
    }
    /// Connect to an IPv4 or IPv6 address.
    pub fn connect_addr(addr: Addr, port: u16) -> Result<TcpStream, isize> {
        let ip6 = match addr {
            Addr::V4(ip) => return TcpStream::connect(ip, port),
            Addr::V6(ip) => ip,
        };
        let fd = check(call1(sys::SOCKET, abi::sock::TCP))?;
        let s = TcpStream { fd };
        check(call4(sys::CONNECT, fd, ip6.as_ptr() as usize, port as usize, abi::sock::AF_INET6))?;
        Ok(s)
    }
    pub fn send(&self, data: &[u8]) -> Result<usize, isize> {
        check(call3(sys::SEND, self.fd, data.as_ptr() as usize, data.len()))
    }
    pub fn send_all(&self, mut data: &[u8]) -> Result<(), isize> {
        while !data.is_empty() {
            let n = self.send(data)?;
            data = &data[n..];
        }
        Ok(())
    }
    /// Receive; returns 0 when the peer closed the connection.
    pub fn recv(&self, buf: &mut [u8]) -> Result<usize, isize> {
        check(call3(sys::RECV, self.fd, buf.as_mut_ptr() as usize, buf.len()))
    }
    pub fn read_to_end(&self, limit: usize) -> Result<Vec<u8>, isize> {
        let mut out = Vec::new();
        let mut buf = alloc::vec![0u8; 16 * 1024];
        loop {
            let n = self.recv(&mut buf)?;
            if n == 0 || out.len() >= limit {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        Ok(out)
    }
}

impl Drop for TcpStream {
    fn drop(&mut self) {
        call1(sys::CLOSE, self.fd);
    }
}

/// Send an ICMP echo request; returns the round trip time in microseconds.
pub fn ping(ip: [u8; 4], seq: u16, timeout_ms: u64) -> Result<u64, isize> {
    check(call3(sys::PING, u32::from_be_bytes(ip) as usize, seq as usize, timeout_ms as usize)).map(|v| v as u64)
}

/// Send an ICMPv6 echo request; returns the round trip time in microseconds.
pub fn ping6(ip: [u8; 16], seq: u16, timeout_ms: u64) -> Result<u64, isize> {
    check(call3(sys::PING6, ip.as_ptr() as usize, seq as usize, timeout_ms as usize)).map(|v| v as u64)
}

/// The interface's IPv6 addresses and default router.
pub fn info6() -> NetInfo6 {
    let mut i = NetInfo6::default();
    call1(sys::NET_INFO6, &mut i as *mut NetInfo6 as usize);
    i
}

pub fn info() -> NetInfo {
    let mut i = NetInfo::default();
    call1(sys::NET_INFO, &mut i as *mut NetInfo as usize);
    i
}

/// If a network link is up but has no address yet (DHCP still running, e.g. just after
/// boot), wait up to `timeout_ms` for one. Returns whether an address is configured.
pub fn wait_for_address(timeout_ms: u64) -> bool {
    let end = crate::time::uptime_ms() + timeout_ms;
    loop {
        let i = info();
        if i.has_ip != 0 {
            return true;
        }
        if i.up == 0 || crate::time::uptime_ms() >= end {
            return false;
        }
        crate::time::sleep_ms(100);
    }
}

pub fn fmt_ip(ip: [u8; 4]) -> String {
    alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

/// HTTP(S) GET following redirects. Returns (status code, headers, body).
///
/// Kept for existing callers; new code should use [`crate::http::get`], which also reports
/// TLS errors and the connection's security.
pub fn http_get(url: &str) -> Result<(u32, String, Vec<u8>), isize> {
    crate::http::get(url).map(|r| (r.status, r.head, r.body)).map_err(|e| e.code())
}

// ---------------------------------------------------------------------------------------------
// TLS

impl tls::Transport for TcpStream {
    fn send(&mut self, data: &[u8]) -> Result<usize, isize> {
        TcpStream::send(self, data)
    }
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, isize> {
        TcpStream::recv(self, buf)
    }
}

/// A TLS client connection over TCP (see [`tls_connect`]).
pub type TlsStream = tls::TlsStream<TcpStream>;

/// Why a TLS connection could not be made.
#[derive(Debug)]
pub enum TlsConnectError {
    /// Name resolution or the TCP connection failed (negative error code).
    Net(isize),
    /// The TLS handshake failed; [`tls::Error::kind`] says whether the certificate was at fault.
    Tls(tls::Error),
}

/// Folders whose `*.pem` / `*.crt` files are trusted in addition to Mozilla's root
/// certificates: the system's, then the user's (copy a private CA there to trust it).
pub const EXTRA_CERT_DIRS: [&str; 2] = ["/sys/certs", "/home/certs"];

/// Earliest believable wall-clock time (2024-01-01). Before it the clock is considered unset
/// and certificates cannot be checked.
const CLOCK_MIN: u64 = 1_704_067_200;

static CONFIG: crate::sync::Mutex<Option<Arc<tls::rustls::ClientConfig>>> = crate::sync::Mutex::new(None);
static EXTRA_ROOTS: AtomicUsize = AtomicUsize::new(0);

fn wall_clock() -> Option<u64> {
    let s = crate::time::now_ms() / 1000;
    (s >= CLOCK_MIN).then_some(s)
}

/// The shared TLS client configuration: TLS 1.3 and 1.2, Mozilla's roots plus the
/// certificates in [`EXTRA_CERT_DIRS`]. Built on first use.
pub fn tls_config() -> Result<Arc<tls::rustls::ClientConfig>, tls::Error> {
    let mut c = CONFIG.lock();
    if let Some(cfg) = c.as_ref() {
        return Ok(cfg.clone());
    }
    let mut trust = tls::Trust::mozilla();
    let mut extra = 0;
    for dir in EXTRA_CERT_DIRS {
        let Ok(entries) = crate::fs::read_dir(dir) else { continue };
        for e in entries {
            let name = e.name();
            if e.is_dir == 0
                && (name.ends_with(".pem") || name.ends_with(".crt"))
                && let Ok(pem) = crate::fs::read(&crate::fs::join(dir, name))
            {
                extra += trust.add_pem(&pem);
            }
        }
    }
    EXTRA_ROOTS.store(extra, Ordering::Relaxed);
    let platform = tls::Platform { random: crate::random_fill, unix_time: wall_clock };
    let cfg = tls::client_config(&platform, trust)?;
    *c = Some(cfg.clone());
    Ok(cfg)
}

/// Forget the cached configuration so the next connection re-reads [`EXTRA_CERT_DIRS`].
pub fn tls_reload_trust() {
    *CONFIG.lock() = None;
}

/// Number of trusted certificates loaded from [`EXTRA_CERT_DIRS`] (after the first connection).
pub fn tls_extra_roots() -> usize {
    EXTRA_ROOTS.load(Ordering::Relaxed)
}

/// Connect to `host:port` and perform a verified TLS handshake. `host` (a DNS name or an
/// IPv4/IPv6 address) is also the name the server certificate must be valid for.
pub fn tls_connect(host: &str, port: u16) -> Result<TlsStream, TlsConnectError> {
    let config = tls_config().map_err(TlsConnectError::Tls)?;
    let ip = resolve_any(host).map_err(TlsConnectError::Net)?;
    let tcp = TcpStream::connect_addr(ip, port).map_err(TlsConnectError::Net)?;
    tls::TlsStream::connect(config, host, tcp).map_err(TlsConnectError::Tls)
}
