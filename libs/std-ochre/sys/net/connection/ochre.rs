//! TCP connections and listeners, and UDP sockets, over the kernel's sockets
//! (SOCKET, CONNECT, SEND, RECV, NET_BIND, NET_LISTEN, NET_ACCEPT,
//! NET_SENDTO, NET_RECVFROM, NET_SOCKNAME), and name lookup (RESOLVE: one
//! address, IPv4 or IPv6); time limits, non-blocking mode and shutdown
//! (NET_SETOPT, NET_SHUTDOWN). Socket options (TTL, multicast, broadcast,
//! keep-alive, no-delay, linger) and peeking are not available.

use crate::fmt;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut};
use crate::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, ToSocketAddrs};
use crate::sys::pal::{abi, call, cvt, syscall};
use crate::sync::OnceLock;
use crate::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use crate::sys::unsupported;
use crate::time::Duration;

pub struct TcpStream {
    fd: usize,
    peer: SocketAddr,
    /// Time limits as set (ms; `u64::MAX`: none), for the getters.
    read_ms: AtomicU64,
    write_ms: AtomicU64,
}

impl TcpStream {
    /// A connected socket: reads and writes wait without a limit, as std
    /// expects (the kernel's default is 30 s).
    fn new(fd: usize, peer: SocketAddr) -> TcpStream {
        call(abi::sys::NET_SETOPT, fd, abi::sock::OPT_RECV_TIMEOUT, usize::MAX);
        call(abi::sys::NET_SETOPT, fd, abi::sock::OPT_SEND_TIMEOUT, usize::MAX);
        TcpStream { fd, peer, read_ms: AtomicU64::new(u64::MAX), write_ms: AtomicU64::new(u64::MAX) }
    }

    fn set_limit(&self, opt: usize, t: Option<Duration>, keep: &AtomicU64) -> io::Result<()> {
        let ms = timeout_ms(t)?;
        cvt(call(abi::sys::NET_SETOPT, self.fd, opt, if ms == u64::MAX { usize::MAX } else { ms as usize }))?;
        keep.store(ms, Ordering::Relaxed);
        Ok(())
    }

    fn limit(keep: &AtomicU64) -> Option<Duration> {
        let ms = keep.load(Ordering::Relaxed);
        (ms != u64::MAX).then(|| Duration::from_millis(ms))
    }
}

fn connect_one(addr: &SocketAddr) -> io::Result<TcpStream> {
    if addr.port() == 0 {
        return Err(io::const_error!(io::ErrorKind::InvalidInput, "port 0 cannot be connected to"));
    }
    let fd = cvt(call(abi::sys::SOCKET, abi::sock::TCP, 0, 0))?;
    let s = TcpStream::new(fd, *addr);
    match addr.ip() {
        IpAddr::V4(ip) => cvt(call(abi::sys::CONNECT, fd, u32::from_be_bytes(ip.octets()) as usize, addr.port() as usize))?,
        IpAddr::V6(ip) => {
            let o = ip.octets();
            cvt(unsafe { syscall(abi::sys::CONNECT, fd, o.as_ptr() as usize, addr.port() as usize, abi::sock::AF_INET6, 0) })?
        }
    };
    Ok(s)
}

impl TcpStream {
    pub fn connect<A: ToSocketAddrs>(addr: A) -> io::Result<TcpStream> {
        let mut last = None;
        for a in addr.to_socket_addrs()? {
            match connect_one(&a) {
                Ok(s) => return Ok(s),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or(io::Error::NO_ADDRESSES))
    }
    pub fn connect_timeout(addr: &SocketAddr, _: Duration) -> io::Result<TcpStream> {
        connect_one(addr)
    }
    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.set_limit(abi::sock::OPT_RECV_TIMEOUT, t, &self.read_ms)
    }
    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.set_limit(abi::sock::OPT_SEND_TIMEOUT, t, &self.write_ms)
    }
    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(Self::limit(&self.read_ms))
    }
    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(Self::limit(&self.write_ms))
    }
    pub fn peek(&self, _: &mut [u8]) -> io::Result<usize> {
        unsupported()
    }
    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        cvt(call(abi::sys::RECV, self.fd, buf.as_mut_ptr() as usize, buf.len()))
    }
    pub fn read_buf(&self, cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        crate::io::default_read_buf(|b| self.read(b), cursor)
    }
    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        crate::io::default_read_vectored(|b| self.read(b), bufs)
    }
    pub fn is_read_vectored(&self) -> bool {
        false
    }
    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        cvt(call(abi::sys::SEND, self.fd, buf.as_ptr() as usize, buf.len()))
    }
    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        crate::io::default_write_vectored(|b| self.write(b), bufs)
    }
    pub fn is_write_vectored(&self) -> bool {
        false
    }
    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.peer)
    }
    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        sock_name(self.fd)
    }
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        let how = match how {
            Shutdown::Read => abi::sock::SHUT_READ,
            Shutdown::Write => abi::sock::SHUT_WRITE,
            Shutdown::Both => abi::sock::SHUT_BOTH,
        };
        cvt(call(abi::sys::NET_SHUTDOWN, self.fd, how, 0)).map(|_| ())
    }
    pub fn duplicate(&self) -> io::Result<TcpStream> {
        // The descriptors share one socket, and so its settings.
        cvt(call(abi::sys::DUP, self.fd, 0, 0)).map(|fd| TcpStream {
            fd,
            peer: self.peer,
            read_ms: AtomicU64::new(self.read_ms.load(Ordering::Relaxed)),
            write_ms: AtomicU64::new(self.write_ms.load(Ordering::Relaxed)),
        })
    }
    pub fn set_linger(&self, _: Option<Duration>) -> io::Result<()> {
        unsupported()
    }
    pub fn linger(&self) -> io::Result<Option<Duration>> {
        Ok(None)
    }
    pub fn set_keepalive(&self, _: bool) -> io::Result<()> {
        unsupported()
    }
    pub fn keepalive(&self) -> io::Result<bool> {
        Ok(false)
    }
    pub fn set_nodelay(&self, _: bool) -> io::Result<()> {
        unsupported()
    }
    pub fn nodelay(&self) -> io::Result<bool> {
        Ok(false)
    }
    pub fn set_ttl(&self, _: u32) -> io::Result<()> {
        unsupported()
    }
    pub fn ttl(&self) -> io::Result<u32> {
        unsupported()
    }
    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        Ok(None)
    }
    pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
        cvt(call(abi::sys::NET_SETOPT, self.fd, abi::sock::OPT_NONBLOCK, on as usize)).map(|_| ())
    }
}

impl Drop for TcpStream {
    fn drop(&mut self) {
        call(abi::sys::CLOSE, self.fd, 0, 0);
    }
}

impl fmt::Debug for TcpStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpStream").field("peer", &self.peer).field("fd", &self.fd).finish()
    }
}

fn to_abi(a: &SocketAddr) -> abi::SockAddr {
    let mut s = abi::SockAddr { port: a.port(), ..abi::SockAddr::default() };
    match a.ip() {
        IpAddr::V4(ip) => {
            s.family = abi::sock::AF_INET as u32;
            s.ip[..4].copy_from_slice(&ip.octets());
        }
        IpAddr::V6(ip) => {
            s.family = abi::sock::AF_INET6 as u32;
            s.ip = ip.octets();
        }
    }
    s
}

fn from_abi(a: &abi::SockAddr) -> SocketAddr {
    let ip = if a.family as usize == abi::sock::AF_INET6 {
        IpAddr::V6(Ipv6Addr::from(a.ip))
    } else {
        IpAddr::V4(Ipv4Addr::new(a.ip[0], a.ip[1], a.ip[2], a.ip[3]))
    };
    SocketAddr::new(ip, a.port)
}

fn sock_name(fd: usize) -> io::Result<SocketAddr> {
    let mut a = abi::SockAddr::default();
    cvt(call(abi::sys::NET_SOCKNAME, fd, &mut a as *mut _ as usize, 0))?;
    Ok(from_abi(&a))
}

/// A timeout as the kernel takes it: none waits without limit, zero is refused
/// (as on other systems).
fn timeout_ms(t: Option<Duration>) -> io::Result<u64> {
    match t {
        None => Ok(u64::MAX),
        Some(d) if d.is_zero() => Err(io::const_error!(io::ErrorKind::InvalidInput, "cannot set a 0 duration timeout")),
        Some(d) => Ok(d.as_millis().clamp(1, u64::MAX as u128 - 1) as u64),
    }
}

fn wait_arg(nonblocking: bool, t: u64) -> usize {
    if nonblocking { 0 } else if t == u64::MAX { usize::MAX } else { t.min(usize::MAX as u64 - 1) as usize }
}

/// A listening TCP socket. The kernel accepts on every address of the
/// machine, whatever address was given to `bind`.
pub struct TcpListener {
    fd: usize,
    local: SocketAddr,
    nonblocking: AtomicBool,
}

fn listen_one(addr: &SocketAddr) -> io::Result<TcpListener> {
    let fd = cvt(call(abi::sys::SOCKET, abi::sock::TCP, 0, 0))?;
    // Closed again by Drop if binding or listening fails.
    let mut l = TcpListener { fd, local: *addr, nonblocking: AtomicBool::new(false) };
    let port = cvt(call(abi::sys::NET_BIND, fd, addr.port() as usize, 0))?;
    cvt(call(abi::sys::NET_LISTEN, fd, abi::sock::MAX_BACKLOG, 0))?;
    l.local.set_port(port as u16);
    Ok(l)
}

impl TcpListener {
    pub fn bind<A: ToSocketAddrs>(addr: A) -> io::Result<TcpListener> {
        let mut last = None;
        for a in addr.to_socket_addrs()? {
            match listen_one(&a) {
                Ok(l) => return Ok(l),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or(io::Error::NO_ADDRESSES))
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }

    pub fn accept(&self) -> io::Result<(TcpStream, SocketAddr)> {
        let mut a = abi::SockAddr::default();
        let wait = if self.nonblocking.load(Ordering::Relaxed) { 0 } else { usize::MAX };
        let fd = cvt(call(abi::sys::NET_ACCEPT, self.fd, &mut a as *mut _ as usize, wait))?;
        let peer = from_abi(&a);
        Ok((TcpStream::new(fd, peer), peer))
    }

    pub fn duplicate(&self) -> io::Result<TcpListener> {
        let fd = cvt(call(abi::sys::DUP, self.fd, 0, 0))?;
        Ok(TcpListener { fd, local: self.local, nonblocking: AtomicBool::new(self.nonblocking.load(Ordering::Relaxed)) })
    }

    pub fn set_ttl(&self, _: u32) -> io::Result<()> {
        unsupported()
    }

    pub fn ttl(&self) -> io::Result<u32> {
        unsupported()
    }

    pub fn set_only_v6(&self, _: bool) -> io::Result<()> {
        unsupported()
    }

    pub fn only_v6(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        Ok(None)
    }

    pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
        self.nonblocking.store(on, Ordering::Relaxed);
        Ok(())
    }
}

impl Drop for TcpListener {
    fn drop(&mut self) {
        call(abi::sys::CLOSE, self.fd, 0, 0);
    }
}

impl fmt::Debug for TcpListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpListener").field("addr", &self.local).field("fd", &self.fd).finish()
    }
}

/// A UDP socket (datagrams of at most 1472 bytes).
pub struct UdpSocket {
    fd: usize,
    /// Read timeout in ms (`u64::MAX`: none).
    read_ms: AtomicU64,
    nonblocking: AtomicBool,
    /// Peer once connected (`connect` may be called once).
    peer: OnceLock<SocketAddr>,
}

impl UdpSocket {
    pub fn bind<A: ToSocketAddrs>(addr: A) -> io::Result<UdpSocket> {
        let mut last = None;
        for a in addr.to_socket_addrs()? {
            let fd = cvt(call(abi::sys::SOCKET, abi::sock::UDP, 0, 0))?;
            let u = UdpSocket { fd, read_ms: AtomicU64::new(u64::MAX), nonblocking: AtomicBool::new(false), peer: OnceLock::new() };
            match cvt(call(abi::sys::NET_BIND, fd, a.port() as usize, 0)) {
                Ok(_) => return Ok(u),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or(io::Error::NO_ADDRESSES))
    }

    fn wait(&self) -> usize {
        wait_arg(self.nonblocking.load(Ordering::Relaxed), self.read_ms.load(Ordering::Relaxed))
    }

    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.peer.get().copied().ok_or(io::const_error!(io::ErrorKind::NotConnected, "not connected"))
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        sock_name(self.fd)
    }

    pub fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let mut a = abi::SockAddr::default();
        let n = cvt(unsafe { syscall(abi::sys::NET_RECVFROM, self.fd, buf.as_mut_ptr() as usize, buf.len(), &mut a as *mut _ as usize, self.wait()) })?;
        Ok((n, from_abi(&a)))
    }

    pub fn peek_from(&self, _: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        unsupported()
    }

    pub fn send_to(&self, buf: &[u8], dst: &SocketAddr) -> io::Result<usize> {
        let a = to_abi(dst);
        cvt(unsafe { syscall(abi::sys::NET_SENDTO, self.fd, buf.as_ptr() as usize, buf.len(), &a as *const _ as usize, 0) })
    }

    pub fn duplicate(&self) -> io::Result<UdpSocket> {
        let fd = cvt(call(abi::sys::DUP, self.fd, 0, 0))?;
        let peer = OnceLock::new();
        if let Some(p) = self.peer.get() {
            let _ = peer.set(*p);
        }
        Ok(UdpSocket {
            fd,
            read_ms: AtomicU64::new(self.read_ms.load(Ordering::Relaxed)),
            nonblocking: AtomicBool::new(self.nonblocking.load(Ordering::Relaxed)),
            peer,
        })
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.read_ms.store(timeout_ms(t)?, Ordering::Relaxed);
        Ok(())
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        // Sending a datagram does not wait for the peer.
        timeout_ms(t).map(|_| ())
    }

    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        let ms = self.read_ms.load(Ordering::Relaxed);
        Ok((ms != u64::MAX).then(|| Duration::from_millis(ms)))
    }

    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(None)
    }

    pub fn set_broadcast(&self, _: bool) -> io::Result<()> {
        unsupported()
    }

    pub fn broadcast(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn set_multicast_loop_v4(&self, _: bool) -> io::Result<()> {
        unsupported()
    }

    pub fn multicast_loop_v4(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn set_multicast_ttl_v4(&self, _: u32) -> io::Result<()> {
        unsupported()
    }

    pub fn multicast_ttl_v4(&self) -> io::Result<u32> {
        unsupported()
    }

    pub fn set_multicast_loop_v6(&self, _: bool) -> io::Result<()> {
        unsupported()
    }

    pub fn multicast_loop_v6(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn join_multicast_v4(&self, _: &Ipv4Addr, _: &Ipv4Addr) -> io::Result<()> {
        unsupported()
    }

    pub fn join_multicast_v6(&self, _: &Ipv6Addr, _: u32) -> io::Result<()> {
        unsupported()
    }

    pub fn leave_multicast_v4(&self, _: &Ipv4Addr, _: &Ipv4Addr) -> io::Result<()> {
        unsupported()
    }

    pub fn leave_multicast_v6(&self, _: &Ipv6Addr, _: u32) -> io::Result<()> {
        unsupported()
    }

    pub fn set_ttl(&self, _: u32) -> io::Result<()> {
        unsupported()
    }

    pub fn ttl(&self) -> io::Result<u32> {
        unsupported()
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        Ok(None)
    }

    pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
        self.nonblocking.store(on, Ordering::Relaxed);
        Ok(())
    }

    pub fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        if self.peer.get().is_none() {
            return Err(io::const_error!(io::ErrorKind::NotConnected, "not connected"));
        }
        cvt(unsafe { syscall(abi::sys::NET_RECVFROM, self.fd, buf.as_mut_ptr() as usize, buf.len(), 0, self.wait()) })
    }

    pub fn peek(&self, _: &mut [u8]) -> io::Result<usize> {
        unsupported()
    }

    pub fn send(&self, buf: &[u8]) -> io::Result<usize> {
        let p = self.peer_addr()?;
        self.send_to(buf, &p)
    }

    pub fn connect<A: ToSocketAddrs>(&self, addr: A) -> io::Result<()> {
        let a = addr.to_socket_addrs()?.next().ok_or(io::Error::NO_ADDRESSES)?;
        if self.peer.get().is_some() {
            return Err(io::const_error!(io::ErrorKind::InvalidInput, "already connected"));
        }
        match a.ip() {
            IpAddr::V4(ip) => cvt(call(abi::sys::CONNECT, self.fd, u32::from_be_bytes(ip.octets()) as usize, a.port() as usize))?,
            IpAddr::V6(ip) => {
                let o = ip.octets();
                cvt(unsafe { syscall(abi::sys::CONNECT, self.fd, o.as_ptr() as usize, a.port() as usize, abi::sock::AF_INET6, 0) })?
            }
        };
        let _ = self.peer.set(a);
        Ok(())
    }
}

impl Drop for UdpSocket {
    fn drop(&mut self) {
        call(abi::sys::CLOSE, self.fd, 0, 0);
    }
}

impl fmt::Debug for UdpSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UdpSocket").field("fd", &self.fd).finish()
    }
}

pub struct LookupHost(Option<SocketAddr>);

impl Iterator for LookupHost {
    type Item = SocketAddr;
    fn next(&mut self) -> Option<SocketAddr> {
        self.0.take()
    }
}

pub fn lookup_host(host: &str, port: u16) -> io::Result<LookupHost> {
    if host.is_empty() || host.len() > 253 {
        return Err(io::const_error!(io::ErrorKind::InvalidInput, "invalid host name"));
    }
    let mut out = [0u8; 16];
    let fam = cvt(unsafe { syscall(abi::sys::RESOLVE, host.as_ptr() as usize, host.len(), out.as_mut_ptr() as usize, abi::sock::RESOLVE_ANY, 0) })?;
    let ip = if fam == 6 { IpAddr::V6(Ipv6Addr::from(out)) } else { IpAddr::V4(Ipv4Addr::new(out[0], out[1], out[2], out[3])) };
    Ok(LookupHost(Some(SocketAddr::new(ip, port))))
}
