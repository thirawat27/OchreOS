//! Networking: TCP/UDP sockets, DNS, ping (IPv4 and IPv6).

use alloc::string::String;
use alloc::vec::Vec;

use crate::sys::{self, call1, call2, call3, call4, check};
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

pub fn fmt_ip(ip: [u8; 4]) -> String {
    alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

/// Simple HTTP/1.0 GET. Returns (status code, headers, body).
pub fn http_get(url: &str) -> Result<(u32, String, Vec<u8>), isize> {
    let u = url.strip_prefix("http://").unwrap_or(url);
    let (hostport, path) = match u.find('/') {
        Some(i) => (&u[..i], &u[i..]),
        None => (u, "/"),
    };
    // `host`, `host:port`, `[v6]` or `[v6]:port`.
    let (host, port) = match hostport.strip_prefix('[').and_then(|h| h.split_once(']')) {
        Some((h, rest)) => (h, rest.strip_prefix(':').and_then(|p| p.parse().ok()).unwrap_or(80)),
        None => match hostport.rfind(':') {
            Some(i) => (&hostport[..i], hostport[i + 1..].parse().unwrap_or(80)),
            None => (hostport, 80),
        },
    };
    let s = TcpStream::connect_addr(resolve_any(host)?, port)?;
    let host = if host.contains(':') { alloc::format!("[{}]", host) } else { String::from(host) };
    let req = alloc::format!("GET {} HTTP/1.0\r\nHost: {}\r\nUser-Agent: Ochre/0.1\r\nAccept: */*\r\nConnection: close\r\n\r\n", path, host);
    s.send_all(req.as_bytes())?;
    let data = s.read_to_end(8 << 20)?;
    let split = data.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4).unwrap_or(data.len());
    let head = String::from_utf8_lossy(&data[..split]).into_owned();
    let code = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let mut body = data[split..].to_vec();
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        body = dechunk(&body);
    }
    let _ = call2;
    Ok((code, head, body))
}

fn dechunk(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let Some(e) = b[i..].windows(2).position(|w| w == b"\r\n") else { break };
        let line = core::str::from_utf8(&b[i..i + e]).unwrap_or("0");
        let n = usize::from_str_radix(line.split(';').next().unwrap_or("0").trim(), 16).unwrap_or(0);
        i += e + 2;
        if n == 0 || i + n > b.len() {
            break;
        }
        out.extend_from_slice(&b[i..i + n]);
        i += n + 2;
    }
    out
}
