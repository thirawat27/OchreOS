//! Networking: TCP/UDP sockets, DNS, ping.

use alloc::string::String;
use alloc::vec::Vec;

use crate::sys::{self, call1, call2, call3, check};
use abi::NetInfo;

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
    let (host, port) = match hostport.rfind(':') {
        Some(i) => (&hostport[..i], hostport[i + 1..].parse().unwrap_or(80)),
        None => (hostport, 80),
    };
    let ip = resolve(host)?;
    let s = TcpStream::connect(ip, port)?;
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
