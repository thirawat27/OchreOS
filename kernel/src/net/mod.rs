//! Networking: the smoltcp TCP/IP stack, the `net` kernel thread and the
//! socket system calls.
//!
//! One [`Stack`] (interface, socket set and the NIC) lives behind the
//! `STACK` spin lock. The `net` thread polls it whenever the card raises
//! an interrupt, a socket call asks for it ([`device::notify`]), or
//! smoltcp's next timer is due; polled cards are serviced every 2 ms while
//! there is traffic. After each poll that changed anything, threads
//! blocked in socket calls are woken through `SOCK_WQ` and re-check their
//! condition with [`wait_for`].
//!
//! User memory is never touched while the stack lock is held: data is
//! staged in kernel buffers first.
//!
//! The interface is dual-stack. IPv4 is configured by DHCP (with the QEMU
//! user-network defaults as a fallback). IPv6 gets a link-local address
//! derived from the MAC (EUI-64) at start-up, and smoltcp's SLAAC adds a
//! global address and default route from router advertisements (it sends
//! router solicitations itself). DNS goes to the DHCP server's resolver; a
//! name with no A record may resolve to its AAAA record.
//!
//! Sockets are identified by a global id stored in the process's fd table
//! (`FdObj::Socket`) and remember their owning pid. Closing a TCP socket
//! starts a graceful shutdown that the network thread finishes (or aborts
//! after a few seconds) in the background.

pub mod device;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering};

use smoltcp::iface::{Config, Interface, PollResult, SocketHandle, SocketSet};
use smoltcp::phy::{self, ChecksumCapabilities, DeviceCapabilities, Medium};
use smoltcp::socket::{dhcpv4, dns, icmp, tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{
    DnsQueryType, EthernetAddress, HardwareAddress, Icmpv4Packet, Icmpv4Repr, Icmpv6Packet, Icmpv6Repr, IpAddress, IpCidr, IpEndpoint, Ipv4Address, Ipv4Cidr,
    Ipv6Address, Ipv6Cidr,
};

use crate::mm::user;
use crate::proc::{self, FdObj};
use crate::sched::WaitQueue;
use crate::sync::SpinLock;
use abi::{NetInfo, NetInfo6, err, sys};
use device::{MAX_FRAME, NET_WQ, NetDevice};

const TCP_RX_BUF: usize = 64 * 1024;
const TCP_TX_BUF: usize = 32 * 1024;
const UDP_BUF: usize = 16 * 1024;
const UDP_MAX_PAYLOAD: usize = 1472;
/// Largest chunk copied per send/recv call.
const IO_CHUNK: usize = 64 * 1024;
const CONNECT_TIMEOUT_MS: u64 = 10_000;
const RECV_TIMEOUT_MS: u64 = 30_000;
const SEND_TIMEOUT_MS: u64 = 30_000;
const RESOLVE_TIMEOUT_MS: u64 = 5_000;
/// How long a closed TCP socket may linger to finish its shutdown.
const LINGER_MS: u64 = 5_000;
/// Use the QEMU user-network defaults when DHCP has not answered by then.
const DHCP_FALLBACK_MS: u64 = 5_000;
/// How long a socket call waits for SLAAC to give the interface an address
/// usable for a non-link-local IPv6 destination.
const SLAAC_WAIT_MS: u64 = 6_000;
/// Poll interval for cards without interrupts while traffic is flowing / idle.
const POLL_BUSY_MS: u64 = 2;
const POLL_IDLE_MS: u64 = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Tcp,
    Udp,
}

struct Sock {
    pid: u32,
    kind: Kind,
    handle: SocketHandle,
    /// Peer of a connected socket.
    remote: Option<IpEndpoint>,
    /// Set once the owner closed it: give up on a graceful shutdown at this time (ns).
    linger_until: Option<u64>,
}

#[derive(Clone)]
struct IpConfig {
    addr: Ipv4Cidr,
    gateway: Option<Ipv4Address>,
    dns: Vec<Ipv4Address>,
}

struct Stack {
    dev: Box<dyn NetDevice>,
    iface: Interface,
    sockets: SocketSet<'static>,
    dhcp: SocketHandle,
    dns: SocketHandle,
    socks: BTreeMap<u32, Sock>,
    cfg: Option<IpConfig>,
    leased: bool,
    rx_packets: u64,
    tx_packets: u64,
    next_port: u16,
    started_ns: u64,
    /// Time (ns) of the last frame sent or received, for the polling interval.
    last_traffic: u64,
    /// IPv6 addresses and router as last logged, to report SLAAC changes.
    v6_seen: (Vec<Ipv6Cidr>, Option<Ipv6Address>),
    /// Which stack this is: a new one is made when the card changes, and
    /// smoltcp handles (DNS queries, ping sockets) held across calls are
    /// only valid in the stack that made them.
    generation: u64,
}

static STACK: SpinLock<Option<Stack>> = SpinLock::named("netstack", None);
/// Woken after every poll that may have changed socket state.
static SOCK_WQ: WaitQueue = WaitQueue::new();
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_IDENT: AtomicU16 = AtomicU16::new(0x4f43);
static GENERATION: AtomicU64 = AtomicU64::new(1);
static NTP_STARTED: AtomicBool = AtomicBool::new(false);

fn now_ns() -> u64 {
    crate::hal::now_ns()
}

fn now() -> Instant {
    Instant::from_micros((now_ns() / 1000) as i64)
}

// ---- smoltcp device adapter ----------------------------------------------------------

/// Borrowed view of the card plus the packet counters, as a smoltcp device.
struct Phy<'a> {
    dev: &'a mut dyn NetDevice,
    rx: &'a mut u64,
    tx: &'a mut u64,
}

struct RxTok(Vec<u8>);

struct TxTok<'a> {
    dev: &'a mut dyn NetDevice,
    tx: &'a mut u64,
}

impl phy::RxToken for RxTok {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl phy::TxToken for TxTok<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut buf = vec![0u8; len];
        let r = f(&mut buf);
        if self.dev.transmit(&buf) {
            *self.tx += 1;
        }
        r
    }
}

impl phy::Device for Phy<'_> {
    type RxToken<'b>
        = RxTok
    where
        Self: 'b;
    type TxToken<'b>
        = TxTok<'b>
    where
        Self: 'b;

    fn receive(&mut self, _t: Instant) -> Option<(RxTok, TxTok<'_>)> {
        let frame = self.dev.receive()?;
        *self.rx += 1;
        Some((RxTok(frame), TxTok { dev: &mut *self.dev, tx: &mut *self.tx }))
    }

    fn transmit(&mut self, _t: Instant) -> Option<TxTok<'_>> {
        if self.dev.can_transmit() { Some(TxTok { dev: &mut *self.dev, tx: &mut *self.tx }) } else { None }
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = MAX_FRAME;
        c.max_burst_size = Some(16);
        c
    }
}

// ---- the stack -----------------------------------------------------------------------

impl Stack {
    fn new(mut dev: Box<dyn NetDevice>) -> Stack {
        let mut mac = dev.mac();
        if mac[0] & 1 != 0 || mac == [0; 6] {
            // smoltcp requires a unicast address.
            mac = [0x02, 0x00, 0x0c, 0x00, 0x00, 0x03];
        }
        let hw = HardwareAddress::Ethernet(EthernetAddress(mac));
        let mut config = Config::new(hw);
        let m = u64::from_le_bytes([mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], 0, 0]);
        config.random_seed = now_ns().wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ m;
        config.slaac = true;
        let (mut rx, mut tx) = (0, 0);
        let mut iface = Interface::new(config, &mut Phy { dev: &mut *dev, rx: &mut rx, tx: &mut tx }, now());
        // The link-local address (fe80::/64 + EUI-64 of the MAC). SLAAC's
        // router solicitations are sent from it, so it must exist before
        // the first poll.
        let fe80 = Ipv6Cidr::new(Ipv6Address::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 64);
        if let Some(ll) = Ipv6Cidr::from_link_prefix(&fe80, hw) {
            iface.update_ip_addrs(|a| {
                let _ = a.push(IpCidr::Ipv6(ll));
            });
            klog!("net: IPv6 link-local {}/{}", ll.address(), ll.prefix_len());
        }
        let mut sockets = SocketSet::new(Vec::new());
        let dhcp = sockets.add(dhcpv4::Socket::new());
        let queries: Vec<Option<dns::DnsQuery>> = (0..4).map(|_| None).collect();
        let dns = sockets.add(dns::Socket::new(&[], queries));
        let t = now_ns();
        Stack {
            dev,
            iface,
            sockets,
            dhcp,
            dns,
            socks: BTreeMap::new(),
            cfg: None,
            leased: false,
            rx_packets: rx,
            tx_packets: tx,
            next_port: 49152 + (t % 16000) as u16,
            started_ns: t,
            last_traffic: t,
            v6_seen: (Vec::new(), None),
            generation: GENERATION.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// The interface's IPv6 addresses (link-local first, as configured).
    fn v6_addrs(&self) -> Vec<Ipv6Cidr> {
        self.iface
            .ip_addrs()
            .iter()
            .filter_map(|a| match a {
                IpCidr::Ipv6(c) => Some(*c),
                _ => None,
            })
            .collect()
    }

    fn v6_router(&self) -> Option<Ipv6Address> {
        match self.iface.routes().get_default_ipv6_route()?.via_router {
            IpAddress::Ipv6(r) => Some(r),
            _ => None,
        }
    }

    /// Whether IPv6 traffic to `dst` has a suitable source address: any
    /// link-local one for link-local destinations, otherwise one from SLAAC.
    fn v6_ready(&self, dst: Ipv6Address) -> bool {
        let link = dst.is_unicast_link_local() || dst.is_multicast();
        self.v6_addrs().iter().any(|c| link || !c.address().is_unicast_link_local())
    }

    /// Log IPv6 address and router changes made by SLAAC.
    fn log_v6_changes(&mut self) -> bool {
        let now = (self.v6_addrs(), self.v6_router());
        if now == self.v6_seen {
            return false;
        }
        for c in now.0.iter().filter(|c| !self.v6_seen.0.contains(c)) {
            if !c.address().is_unicast_link_local() {
                klog!("net: IPv6 SLAAC address {}/{} router {}", c.address(), c.prefix_len(), now.1.unwrap_or(Ipv6Address::UNSPECIFIED));
            }
        }
        for c in self.v6_seen.0.iter().filter(|c| !now.0.contains(c)) {
            klog!("net: IPv6 address {}/{} expired", c.address(), c.prefix_len());
        }
        self.v6_seen = now;
        true
    }

    fn alloc_port(&mut self) -> u16 {
        let p = self.next_port;
        self.next_port = if p >= 65000 { 49152 } else { p + 1 };
        p
    }

    /// Run smoltcp once and handle DHCP and closed sockets. Returns whether
    /// anything changed and the delay until the next poll is due.
    fn poll(&mut self) -> (bool, Option<u64>) {
        let (rx0, tx0) = (self.rx_packets, self.tx_packets);
        let t = now();
        let r = {
            let mut phy = Phy { dev: &mut *self.dev, rx: &mut self.rx_packets, tx: &mut self.tx_packets };
            self.iface.poll(t, &mut phy, &mut self.sockets)
        };
        let mut changed = r == PollResult::SocketStateChanged || rx0 != self.rx_packets || tx0 != self.tx_packets;
        if changed {
            self.last_traffic = now_ns();
        }
        changed |= self.log_v6_changes();

        // DHCP.
        let ev = match self.sockets.get_mut::<dhcpv4::Socket>(self.dhcp).poll() {
            Some(dhcpv4::Event::Configured(c)) => Some(Some((c.address, c.router, c.dns_servers.iter().copied().collect::<Vec<_>>()))),
            Some(dhcpv4::Event::Deconfigured) => Some(None),
            None => None,
        };
        match ev {
            Some(Some((addr, gw, dns))) => {
                self.leased = true;
                self.apply(Some(IpConfig { addr, gateway: gw, dns }), "DHCP");
                changed = true;
            }
            Some(None) if self.leased => {
                self.leased = false;
                self.apply(None, "");
                klog!("net: DHCP lease lost");
                changed = true;
            }
            _ => {}
        }
        if self.cfg.is_none() && !self.leased && now_ns() - self.started_ns > DHCP_FALLBACK_MS * 1_000_000 {
            let cfg = IpConfig {
                addr: Ipv4Cidr::new(Ipv4Address::new(10, 0, 2, 15), 24),
                gateway: Some(Ipv4Address::new(10, 0, 2, 2)),
                dns: vec![Ipv4Address::new(10, 0, 2, 3)],
            };
            self.apply(Some(cfg), "static fallback, no DHCP answer");
            changed = true;
        }

        // Finish or abort the shutdown of sockets their owners closed.
        let ns = now_ns();
        let mut gone = Vec::new();
        for (&id, s) in self.socks.iter() {
            let Some(until) = s.linger_until else { continue };
            let t = self.sockets.get_mut::<tcp::Socket>(s.handle);
            match t.state() {
                tcp::State::Closed | tcp::State::TimeWait => gone.push(id),
                // The abort's reset goes out on the next poll; the socket is then Closed.
                _ if ns > until => t.abort(),
                _ => {}
            }
        }
        for id in gone {
            if let Some(s) = self.socks.remove(&id) {
                self.sockets.remove(s.handle);
            }
        }

        let delay = self.iface.poll_delay(now(), &self.sockets).map(|d| d.total_millis());
        (changed, delay)
    }

    fn apply(&mut self, cfg: Option<IpConfig>, how: &str) {
        self.iface.update_ip_addrs(|a| {
            // IPv6 addresses are managed separately (link-local and SLAAC).
            a.retain(|c| !matches!(c, IpCidr::Ipv4(_)));
            if let Some(c) = &cfg {
                let _ = a.push(IpCidr::Ipv4(c.addr));
            }
        });
        let routes = self.iface.routes_mut();
        routes.remove_default_ipv4_route();
        if let Some(gw) = cfg.as_ref().and_then(|c| c.gateway) {
            let _ = routes.add_default_ipv4_route(gw);
        }
        let servers: Vec<IpAddress> = cfg.iter().flat_map(|c| c.dns.iter().map(|&d| IpAddress::Ipv4(d))).collect();
        self.sockets.get_mut::<dns::Socket>(self.dns).update_servers(&servers);
        if let Some(c) = &cfg {
            let m = self.dev.mac();
            let unspec = Ipv4Address::UNSPECIFIED;
            klog!(
                "net: {} mac {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} ip {}/{} gw {} dns {} ({})",
                self.dev.name(),
                m[0],
                m[1],
                m[2],
                m[3],
                m[4],
                m[5],
                c.addr.address(),
                c.addr.prefix_len(),
                c.gateway.unwrap_or(unspec),
                c.dns.first().copied().unwrap_or(unspec),
                how
            );
        }
        self.cfg = cfg;
    }

    /// The caller's socket, checking ownership.
    fn sock(&self, id: u32, pid: u32) -> Result<&Sock, isize> {
        match self.socks.get(&id) {
            Some(s) if s.pid == pid && s.linger_until.is_none() => Ok(s),
            _ => Err(-err::EBADF),
        }
    }
}

// ---- network thread ------------------------------------------------------------------

/// Start the network thread. Called from `kmain`; the thread waits for a
/// card if none was found (a USB adapter may be plugged in later).
pub fn start() {
    if !device::has_pending() {
        klog!("net: no network card yet");
    }
    crate::sched::spawn_kernel("net", net_main);
}

/// How long the card in use must have had no link before a spare with one
/// replaces it (cards may report no link for a moment while negotiating).
const LINK_SWITCH_MS: u64 = 3_000;

/// Pick the card to use (see `device`): drop an unplugged one, replace one
/// without link by a spare that has a link, start with the best spare when
/// there is none. Returns whether a card is in use.
fn manage_card(g: &mut Option<Stack>, down_since: &mut Option<u64>, seen: &mut usize) -> bool {
    let t = now_ns();
    let registered = device::registered();
    if let Some(s) = g.as_ref() {
        if registered != *seen && s.dev.link_up() {
            klog!("net: {} stays in use (link up); spare cards: {}", s.dev.name(), device::spare_names().join(", "));
        }
        if s.dev.is_gone() {
            klog!("net: {} removed, network down", s.dev.name());
            *g = None;
        } else if s.dev.link_up() {
            *down_since = None;
        } else if t - *down_since.get_or_insert(t) > LINK_SWITCH_MS * 1_000_000
            && let Some(new) = device::take_with_link()
        {
            let old = g.take().unwrap().dev;
            klog!("net: {} has no link, switching to {}", old.name(), new.name());
            device::put_back(old);
            *g = Some(Stack::new(new));
            *down_since = None;
        }
    }
    if g.is_none()
        && let Some(dev) = device::take_best()
    {
        klog!("net: using {}", dev.name());
        *g = Some(Stack::new(dev));
        *down_since = None;
    }
    *seen = registered;
    g.is_some()
}

fn net_main() {
    let mut last_wake = 0u64;
    let mut down_since = None;
    let mut seen = 0;
    loop {
        device::take_kick();
        let state = {
            let mut g = STACK.lock();
            if manage_card(&mut g, &mut down_since, &mut seen) {
                let s = g.as_mut().unwrap();
                let (changed, delay) = s.poll();
                Some((changed, delay, now_ns() - s.last_traffic < 1_000_000_000, s.cfg.is_some(), s.dev.has_irq()))
            } else {
                None
            }
        };
        let Some((changed, delay, busy, configured, has_irq)) = state else {
            // No card: socket waiters see ENETDOWN; wait for one to be registered.
            SOCK_WQ.wake_all();
            crate::poll::notify();
            NET_WQ.wait_until(device::kicked);
            continue;
        };
        let t = now_ns();
        // Socket waiters re-check on changes, and at least every 250 ms.
        if changed || t - last_wake > 250_000_000 {
            last_wake = t;
            SOCK_WQ.wake_all();
            crate::poll::notify();
        }
        if configured && !NTP_STARTED.swap(true, Ordering::AcqRel) {
            crate::sched::spawn_kernel("ntp", ntp_main);
        }
        let mut wait_ms = delay.unwrap_or(1000).min(1000);
        if !has_irq {
            wait_ms = wait_ms.min(if busy { POLL_BUSY_MS } else { POLL_IDLE_MS });
        }
        if wait_ms > 0 {
            NET_WQ.wait_until_timeout(Some(now_ns() + wait_ms * 1_000_000), device::kicked);
        }
    }
}

// ---- blocking helpers ----------------------------------------------------------------

fn with_stack<R>(f: impl FnOnce(&mut Stack) -> R) -> Result<R, isize> {
    let mut g = STACK.lock();
    let s = g.as_mut().ok_or(-err::ENETDOWN)?;
    Ok(f(s))
}

/// Block until `f` returns `Some`, re-evaluating it after each network
/// poll. Gives -ETIMEDOUT at `deadline` (ns) and -EINTR if the process is
/// killed. The network thread is kicked afterwards, since `f` usually
/// queued data or freed buffer space.
fn wait_for<R>(deadline: u64, mut f: impl FnMut(&mut Stack) -> Option<Result<R, isize>>) -> Result<R, isize> {
    let mut out = None;
    SOCK_WQ.wait_until_timeout(Some(deadline), || {
        let mut g = STACK.lock();
        out = match g.as_mut() {
            None => Some(Err(-err::ENETDOWN)),
            Some(s) => f(s),
        };
        out.is_some()
    });
    device::notify();
    match out {
        Some(r) => r,
        None if proc::current_killed() => Err(-err::EINTR),
        None => Err(-err::ETIMEDOUT),
    }
}

fn deadline(ms: u64) -> u64 {
    now_ns() + ms * 1_000_000
}

/// Wait until the interface has an address (DHCP may still be running at boot).
fn wait_configured(until: u64) -> Result<(), isize> {
    wait_for(until, |s| s.cfg.is_some().then_some(Ok(()))).map_err(|e| if e == -err::ETIMEDOUT { -err::ENETDOWN } else { e })
}

/// Wait until traffic to `dst` can be sent: DHCP (or its fallback) for
/// IPv4, a suitable source address for IPv6 (SLAAC may still be running).
fn wait_route(dst: IpAddress, until: u64) -> Result<(), isize> {
    match dst {
        IpAddress::Ipv4(_) => wait_configured(until),
        IpAddress::Ipv6(v6) => {
            let until = until.min(deadline(SLAAC_WAIT_MS));
            wait_for(until, |s| s.v6_ready(v6).then_some(Ok(()))).map_err(|e| if e == -err::ETIMEDOUT { -err::EHOSTUNREACH } else { e })
        }
    }
}

// ---- kernel-level socket API (used by the syscalls and NTP) ----------------------------

fn open(kind: usize, pid: u32) -> Result<u32, isize> {
    let kind = match kind {
        abi::sock::TCP => Kind::Tcp,
        abi::sock::UDP => Kind::Udp,
        _ => return Err(-err::EINVAL),
    };
    with_stack(|s| {
        let handle = match kind {
            Kind::Tcp => {
                let rx = tcp::SocketBuffer::new(vec![0u8; TCP_RX_BUF]);
                let tx = tcp::SocketBuffer::new(vec![0u8; TCP_TX_BUF]);
                s.sockets.add(tcp::Socket::new(rx, tx))
            }
            Kind::Udp => {
                let rx = udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 16], vec![0u8; UDP_BUF]);
                let tx = udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 16], vec![0u8; UDP_BUF]);
                s.sockets.add(udp::Socket::new(rx, tx))
            }
        };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        s.socks.insert(id, Sock { pid, kind, handle, remote: None, linger_until: None });
        id
    })
}

fn connect(id: u32, pid: u32, ip: IpAddress, port: u16) -> Result<(), isize> {
    let until = deadline(CONNECT_TIMEOUT_MS);
    wait_route(ip, until)?;
    let remote = IpEndpoint::new(ip, port);
    let kind = with_stack(|s| -> Result<Kind, isize> {
        let sk = s.sock(id, pid)?;
        let (kind, handle) = (sk.kind, sk.handle);
        if s.socks[&id].remote.is_some() {
            return Err(-err::EINVAL);
        }
        let local = s.alloc_port();
        match kind {
            Kind::Tcp => {
                let cx = s.iface.context();
                s.sockets.get_mut::<tcp::Socket>(handle).connect(cx, remote, local).map_err(|e| match e {
                    tcp::ConnectError::InvalidState => -err::EINVAL,
                    tcp::ConnectError::Unaddressable => -err::EHOSTUNREACH,
                })?;
            }
            Kind::Udp => {
                s.sockets.get_mut::<udp::Socket>(handle).bind(local).map_err(|_| -err::EINVAL)?;
            }
        }
        if let Some(sk) = s.socks.get_mut(&id) {
            sk.remote = Some(remote);
        }
        Ok(kind)
    })??;
    if kind == Kind::Udp {
        return Ok(());
    }
    device::notify();
    let r = wait_for(until, |s| {
        let Ok(sk) = s.sock(id, pid) else { return Some(Err(-err::EBADF)) };
        match s.sockets.get::<tcp::Socket>(sk.handle).state() {
            tcp::State::SynSent | tcp::State::SynReceived => None,
            // A reset in SYN-SENT closes the socket.
            tcp::State::Closed => Some(Err(-err::ECONNREFUSED)),
            _ => Some(Ok(())),
        }
    });
    if r.is_err() {
        // Leave the socket unconnected (and stop retransmitting the SYN).
        let _ = with_stack(|s| {
            if let Some(sk) = s.socks.get_mut(&id) {
                sk.remote = None;
                s.sockets.get_mut::<tcp::Socket>(sk.handle).abort();
            }
        });
    }
    r
}

/// Send from a kernel buffer; returns the number of bytes queued.
fn send_buf(id: u32, pid: u32, data: &[u8]) -> Result<usize, isize> {
    if data.is_empty() {
        return Ok(0);
    }
    wait_for(deadline(SEND_TIMEOUT_MS), |s| {
        let sk = match s.sock(id, pid) {
            Ok(sk) => sk,
            Err(e) => return Some(Err(e)),
        };
        let Some(remote) = sk.remote else { return Some(Err(-err::ENOTCONN)) };
        match sk.kind {
            Kind::Tcp => {
                let t = s.sockets.get_mut::<tcp::Socket>(sk.handle);
                if !t.may_send() {
                    return Some(Err(-err::EPIPE));
                }
                if !t.can_send() {
                    return None;
                }
                Some(t.send_slice(data).map_err(|_| -err::EPIPE))
            }
            Kind::Udp => {
                if data.len() > UDP_MAX_PAYLOAD {
                    return Some(Err(-err::EINVAL));
                }
                match s.sockets.get_mut::<udp::Socket>(sk.handle).send_slice(data, remote) {
                    Ok(()) => Some(Ok(data.len())),
                    Err(udp::SendError::BufferFull) => None,
                    Err(udp::SendError::Unaddressable) => Some(Err(-err::EHOSTUNREACH)),
                }
            }
        }
    })
}

/// Receive into a kernel buffer; 0 means the peer closed the connection.
fn recv_buf(id: u32, pid: u32, buf: &mut [u8], timeout_ms: u64) -> Result<usize, isize> {
    if buf.is_empty() {
        return Ok(0);
    }
    wait_for(deadline(timeout_ms), |s| {
        let sk = match s.sock(id, pid) {
            Ok(sk) => sk,
            Err(e) => return Some(Err(e)),
        };
        let Some(remote) = sk.remote else { return Some(Err(-err::ENOTCONN)) };
        match sk.kind {
            Kind::Tcp => {
                let t = s.sockets.get_mut::<tcp::Socket>(sk.handle);
                if t.can_recv() {
                    return match t.recv_slice(buf) {
                        Ok(0) => None,
                        Ok(n) => Some(Ok(n)),
                        Err(_) => Some(Ok(0)),
                    };
                }
                // FIN received, reset or aborted: end of stream.
                if !t.may_recv() { Some(Ok(0)) } else { None }
            }
            Kind::Udp => {
                let u = s.sockets.get_mut::<udp::Socket>(sk.handle);
                loop {
                    match u.recv_slice(buf) {
                        Ok((n, meta)) if meta.endpoint == remote => return Some(Ok(n)),
                        Ok(_) => continue, // from someone else
                        Err(udp::RecvError::Truncated) => {
                            // Datagram larger than the buffer: drop it.
                            let _ = u.recv();
                            continue;
                        }
                        Err(udp::RecvError::Exhausted) => return None,
                    }
                }
            }
        }
    })
}

/// Release a socket (TCP connections are shut down in the background).
fn release(id: u32) {
    let _ = with_stack(|s| {
        let Some(sk) = s.socks.get_mut(&id) else { return };
        if sk.linger_until.is_some() {
            return;
        }
        let handle = sk.handle;
        let open = sk.kind == Kind::Tcp && {
            let t = s.sockets.get_mut::<tcp::Socket>(handle);
            t.close();
            t.state() != tcp::State::Closed
        };
        if open {
            sk.linger_until = Some(deadline(LINGER_MS));
        } else {
            s.socks.remove(&id);
            s.sockets.remove(handle);
        }
    });
    device::notify();
}

/// Resolve a host name or address literal. Asks for the A record first;
/// with `any`, a name without one resolves to its AAAA record (and IPv6
/// literals are accepted).
fn resolve(name: &str, timeout_ms: u64, any: bool) -> Result<IpAddress, isize> {
    if let Ok(ip) = name.parse::<Ipv4Address>() {
        return Ok(IpAddress::Ipv4(ip));
    }
    let bare = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')).unwrap_or(name);
    if let Ok(ip) = bare.parse::<Ipv6Address>() {
        return if any { Ok(IpAddress::Ipv6(ip)) } else { Err(-err::EINVAL) };
    }
    if name.eq_ignore_ascii_case("localhost") {
        return Ok(IpAddress::Ipv4(Ipv4Address::LOCALHOST));
    }
    let until = deadline(timeout_ms);
    wait_configured(until)?;
    let r = query(name, DnsQueryType::A, until);
    if any && r == Err(-err::EHOSTUNREACH) {
        return query(name, DnsQueryType::Aaaa, until);
    }
    r
}

/// One DNS query; the first address of the record type asked for.
fn query(name: &str, qtype: DnsQueryType, until: u64) -> Result<IpAddress, isize> {
    let (q, generation) = with_stack(|s| {
        let cx = s.iface.context();
        s.sockets.get_mut::<dns::Socket>(s.dns).start_query(cx, name, qtype).map_err(|_| -err::EINVAL).map(|q| (q, s.generation))
    })??;
    device::notify();
    let r = wait_for(until, |s| {
        if s.generation != generation {
            // The card changed meanwhile: the query went with the old stack.
            return Some(Err(-err::ENETDOWN));
        }
        match s.sockets.get_mut::<dns::Socket>(s.dns).get_query_result(q) {
            Ok(addrs) => Some(
                addrs
                    .iter()
                    .copied()
                    .find(|a| match qtype {
                        DnsQueryType::Aaaa => matches!(a, IpAddress::Ipv6(_)),
                        _ => matches!(a, IpAddress::Ipv4(_)),
                    })
                    .ok_or(-err::EHOSTUNREACH),
            ),
            Err(dns::GetQueryResultError::Pending) => None,
            Err(dns::GetQueryResultError::Failed) => Some(Err(-err::EHOSTUNREACH)),
        }
    });
    if r == Err(-err::ETIMEDOUT) || r == Err(-err::EINTR) {
        let _ = with_stack(|s| {
            if s.generation == generation {
                s.sockets.get_mut::<dns::Socket>(s.dns).cancel_query(q)
            }
        });
    }
    r
}

/// Send an ICMP (IPv4) or ICMPv6 echo request and wait for the reply;
/// returns the RTT in µs.
fn ping(ip: IpAddress, seq: u16, timeout_ms: u64) -> Result<u64, isize> {
    let until = deadline(timeout_ms);
    wait_route(ip, until)?;
    let ident = NEXT_IDENT.fetch_add(1, Ordering::Relaxed);
    let caps = ChecksumCapabilities::default();
    let payload = *b"Ochre ping payload 0123456789abc";
    let (handle, generation) = with_stack(|s| -> Result<(SocketHandle, u64), isize> {
        let rx = icmp::PacketBuffer::new(vec![icmp::PacketMetadata::EMPTY; 4], vec![0u8; 1024]);
        let tx = icmp::PacketBuffer::new(vec![icmp::PacketMetadata::EMPTY; 4], vec![0u8; 1024]);
        let h = s.sockets.add(icmp::Socket::new(rx, tx));
        let sock = s.sockets.get_mut::<icmp::Socket>(h);
        let r = sock.bind(icmp::Endpoint::Ident(ident)).map_err(|_| -err::EINVAL).and_then(|_| {
            match ip {
                IpAddress::Ipv4(_) => {
                    let repr = Icmpv4Repr::EchoRequest { ident, seq_no: seq, data: &payload };
                    let buf = sock.send(repr.buffer_len(), ip).map_err(|_| -err::EHOSTUNREACH)?;
                    repr.emit(&mut Icmpv4Packet::new_unchecked(buf), &caps);
                }
                IpAddress::Ipv6(dst) => {
                    // The socket recomputes the checksum with the real
                    // source address when it sends the packet.
                    let repr = Icmpv6Repr::EchoRequest { ident, seq_no: seq, data: &payload };
                    let buf = sock.send(repr.buffer_len(), ip).map_err(|_| -err::EHOSTUNREACH)?;
                    repr.emit(&Ipv6Address::UNSPECIFIED, &dst, &mut Icmpv6Packet::new_unchecked(buf), &ChecksumCapabilities::ignored());
                }
            }
            Ok(())
        });
        if let Err(e) = r {
            s.sockets.remove(h);
            return Err(e);
        }
        Ok((h, s.generation))
    })??;
    let t0 = now_ns();
    device::notify();
    let r = wait_for(until, |s| {
        if s.generation != generation {
            return Some(Err(-err::ENETDOWN));
        }
        let sock = s.sockets.get_mut::<icmp::Socket>(handle);
        while let Ok((data, from)) = sock.recv() {
            if from != ip {
                continue;
            }
            // The interface already verified the checksum on receipt.
            let reply = match ip {
                IpAddress::Ipv4(_) => Icmpv4Packet::new_checked(data).ok().and_then(|p| match Icmpv4Repr::parse(&p, &caps) {
                    Ok(Icmpv4Repr::EchoReply { ident, seq_no, .. }) => Some((ident, seq_no)),
                    _ => None,
                }),
                IpAddress::Ipv6(src) => Icmpv6Packet::new_checked(data).ok().and_then(|p| {
                    match Icmpv6Repr::parse(&src, &Ipv6Address::UNSPECIFIED, &p, &ChecksumCapabilities::ignored()) {
                        Ok(Icmpv6Repr::EchoReply { ident, seq_no, .. }) => Some((ident, seq_no)),
                        _ => None,
                    }
                }),
            };
            if reply == Some((ident, seq)) {
                return Some(Ok((now_ns() - t0) / 1000));
            }
        }
        None
    });
    let _ = with_stack(|s| {
        if s.generation == generation {
            s.sockets.remove(handle);
        }
    });
    r
}

// ---- system calls --------------------------------------------------------------------

pub fn syscall(num: usize, a: [usize; 6]) -> Result<isize, isize> {
    let pid = proc::current_pid();
    match num {
        sys::SOCKET => {
            let id = open(a[0], pid)?;
            let p = proc::current_process().ok_or(-err::ESRCH)?;
            match p.alloc_fd(FdObj::Socket(id)) {
                Ok(fd) => Ok(fd as isize),
                Err(e) => {
                    release(id);
                    Err(e)
                }
            }
        }
        sys::CONNECT => {
            let id = socket_fd(a[0])?;
            let ip = match a[3] {
                0 | abi::sock::AF_INET => IpAddress::Ipv4(Ipv4Address::from(a[1] as u32)),
                abi::sock::AF_INET6 => IpAddress::Ipv6(Ipv6Address::from(user::read_val::<[u8; 16]>(a[1])?)),
                _ => return Err(-err::EINVAL),
            };
            connect(id, pid, ip, a[2] as u16).map(|_| 0)
        }
        sys::SEND => send(socket_fd(a[0])?, a[1], a[2]),
        sys::RECV => recv(socket_fd(a[0])?, a[1], a[2], None),
        sys::RESOLVE => {
            if a[1] == 0 || a[1] > 253 {
                return Err(-err::EINVAL);
            }
            let name = user::read_str(a[0], a[1])?;
            let any = a[3] & abi::sock::RESOLVE_ANY != 0;
            match resolve(name.trim(), RESOLVE_TIMEOUT_MS, any)? {
                IpAddress::Ipv4(ip) if any => {
                    let mut out = [0u8; 16];
                    out[..4].copy_from_slice(&ip.octets());
                    user::write_val(a[2], &out)?;
                    Ok(4)
                }
                IpAddress::Ipv4(ip) => {
                    user::write_val(a[2], &ip.octets())?;
                    Ok(0)
                }
                IpAddress::Ipv6(ip) => {
                    user::write_val(a[2], &ip.octets())?;
                    Ok(6)
                }
            }
        }
        sys::NET_INFO => {
            user::write_val(a[0], &info())?;
            Ok(0)
        }
        sys::PING => {
            let ip = IpAddress::Ipv4(Ipv4Address::from(a[0] as u32));
            let us = ping(ip, a[1] as u16, (a[2] as u64).clamp(1, 60_000))?;
            Ok(us as isize)
        }
        sys::PING6 => {
            let ip = IpAddress::Ipv6(Ipv6Address::from(user::read_val::<[u8; 16]>(a[0])?));
            let us = ping(ip, a[1] as u16, (a[2] as u64).clamp(1, 60_000))?;
            Ok(us as isize)
        }
        sys::NET_INFO6 => {
            user::write_val(a[0], &info6())?;
            Ok(0)
        }
        _ => Err(-err::ENOSYS),
    }
}

fn socket_fd(fd: usize) -> Result<u32, isize> {
    match proc::current_process().ok_or(-err::ESRCH)?.get_fd(fd)? {
        FdObj::Socket(id) => Ok(id),
        _ => Err(-err::EBADF),
    }
}

fn info() -> NetInfo {
    let mut i = NetInfo::default();
    let _ = with_stack(|s| {
        i.up = 1;
        i.mac = s.dev.mac();
        let name = s.dev.name().as_bytes();
        let n = name.len().min(i.driver.len());
        i.driver[..n].copy_from_slice(&name[..n]);
        i.rx_packets = s.rx_packets;
        i.tx_packets = s.tx_packets;
        if let Some(c) = &s.cfg {
            i.has_ip = 1;
            i.ip = c.addr.address().octets();
            i.prefix = c.addr.prefix_len() as u32;
            i.gateway = c.gateway.map(|g| g.octets()).unwrap_or_default();
            i.dns = c.dns.first().map(|d| d.octets()).unwrap_or_default();
        }
    });
    i
}

fn info6() -> NetInfo6 {
    let mut i = NetInfo6::default();
    let _ = with_stack(|s| {
        for (n, c) in s.v6_addrs().iter().take(i.addrs.len()).enumerate() {
            i.addrs[n] = c.address().octets();
            i.prefix[n] = c.prefix_len();
            i.count += 1;
            if !c.address().is_unicast_link_local() {
                i.flags |= abi::NET6_SLAAC;
            }
        }
        if let Some(r) = s.v6_router() {
            i.router = r.octets();
            i.flags |= abi::NET6_ROUTER;
        }
    });
    i
}

/// `POLL` events of socket `id` owned by the calling process.
pub fn poll_events(id: u32) -> u16 {
    use abi::poll::{ERR, HUP, IN, NVAL, OUT};
    let pid = proc::current_pid();
    with_stack(|s| {
        let Ok(sk) = s.sock(id, pid) else { return NVAL };
        match sk.kind {
            Kind::Tcp => {
                let t = s.sockets.get::<tcp::Socket>(sk.handle);
                if sk.remote.is_none() {
                    return 0; // not connected yet: nothing to wait for
                }
                let mut e = 0;
                if t.can_recv() {
                    e |= IN;
                }
                if !t.may_recv() {
                    e |= IN | HUP; // end of stream: a read returns 0 at once
                }
                if t.can_send() {
                    e |= OUT;
                }
                if t.state() == tcp::State::Closed {
                    e |= HUP | ERR;
                }
                e
            }
            Kind::Udp => {
                let u = s.sockets.get::<udp::Socket>(sk.handle);
                (if u.can_recv() { IN } else { 0 }) | (if u.can_send() { OUT } else { 0 })
            }
        }
    })
    .unwrap_or(NVAL)
}

/// The fd referring to socket `id` was closed (or its process exited).
pub fn close(id: u32) {
    release(id);
}

/// recv(2) on a socket: copy at most `len` bytes to `user_buf`.
pub fn recv(id: u32, user_buf: usize, len: usize, timeout: Option<u64>) -> Result<isize, isize> {
    let mut tmp = vec![0u8; len.min(IO_CHUNK)];
    let n = recv_buf(id, proc::current_pid(), &mut tmp, timeout.unwrap_or(RECV_TIMEOUT_MS))?;
    user::copy_to_user(user_buf, &tmp[..n])?;
    Ok(n as isize)
}

/// send(2) on a socket: queue up to `len` bytes from `user_buf`.
pub fn send(id: u32, user_buf: usize, len: usize) -> Result<isize, isize> {
    let data = user::read_bytes(user_buf, len.min(IO_CHUNK))?;
    send_buf(id, proc::current_pid(), &data).map(|n| n as isize)
}

// ---- NTP -----------------------------------------------------------------------------

const NTP_SERVER: &str = "pool.ntp.org";
const NTP_FALLBACK: Ipv4Address = Ipv4Address::new(162, 159, 200, 123);
/// Seconds between 1900-01-01 (NTP epoch) and 1970-01-01.
const NTP_UNIX_OFFSET: u64 = 2_208_988_800;

/// One SNTP query; returns Unix seconds.
fn sntp(ip: Ipv4Address) -> Result<u64, isize> {
    let id = open(abi::sock::UDP, 0)?;
    let r = (|| {
        connect(id, 0, IpAddress::Ipv4(ip), 123)?;
        let mut req = [0u8; 48];
        req[0] = 0x1b; // LI 0, version 3, mode 3 (client)
        send_buf(id, 0, &req)?;
        let mut resp = [0u8; 48];
        let n = recv_buf(id, 0, &mut resp, 3000)?;
        let secs = u32::from_be_bytes([resp[40], resp[41], resp[42], resp[43]]) as u64;
        // Expect a server-mode reply with a sane transmit time.
        if n < 48 || resp[0] & 7 != 4 || resp[1] == 0 || secs <= NTP_UNIX_OFFSET {
            return Err(-err::EIO);
        }
        Ok(secs - NTP_UNIX_OFFSET)
    })();
    release(id);
    r
}

fn ntp_main() {
    for attempt in 0..3u64 {
        let ip = match resolve(NTP_SERVER, RESOLVE_TIMEOUT_MS, false) {
            Ok(IpAddress::Ipv4(ip)) => ip,
            _ => NTP_FALLBACK,
        };
        match sntp(ip) {
            Ok(secs) => {
                crate::time::set_unix(secs as i64);
                klog!("net: time synchronised via NTP ({}, unix {})", ip, secs);
                return;
            }
            Err(e) => klog!("net: NTP query to {} failed: {}", ip, abi::err::name(e)),
        }
        crate::sched::sleep_ms(3000 * (attempt + 1));
    }
    klog!("net: giving up on NTP");
}
