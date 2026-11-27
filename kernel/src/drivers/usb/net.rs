//! USB network adapters: CDC Ethernet (ECM) and RNDIS, as phones present
//! them for USB tethering (Android uses RNDIS) and as most USB Ethernet
//! dongles and QEMU's `usb-net` do. Descriptor matching and the framing are
//! in the host-tested `usbnet` crate; this module drives the device.
//!
//! The network thread calls [`NetDevice`] methods with the stack's spin lock
//! held, so they must not sleep: they only move frames through two queues.
//! A receive thread keeps one bulk IN transfer pending, checks what arrives
//! and queues the frames (then wakes the network thread); a transmit thread
//! sends queued frames on the bulk OUT pipe and, for RNDIS, reads the
//! device's status messages when it announces one. When the device is
//! unplugged both threads end and the card reports itself gone, so the
//! network thread drops it (see `net::device`).
//!
//! A device offering both protocols in different configurations (QEMU's
//! `usb-net` does) is set to CDC-ECM, the standard class; the kernel command
//! line word `usbnet=rndis` prefers RNDIS instead.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use usbnet::{Function, Protocol, ecm, rndis};

use super::xhci::{ClassDriver, Device};
use super::{EndpointDesc, RT_CLASS_IFACE_IN, RT_CLASS_IFACE_OUT, RT_DEV_IN, RT_IFACE_OUT, UsbError};
use crate::drivers::virtio::DmaBuf;
use crate::net::device::{self, NetDevice};
use crate::sched::{self, WaitQueue};
use crate::sync::SpinLock;

/// Frames waiting in each direction before new ones are dropped.
const RX_QUEUE: usize = 128;
const TX_QUEUE: usize = 64;
/// Receive buffer: one ECM frame, or an RNDIS transfer (the most we accept,
/// told to the device in REMOTE_NDIS_INITIALIZE_MSG).
const ECM_RX_LEN: usize = 2048;
const RNDIS_RX_LEN: usize = 16384;
const TX_LEN: usize = 2048;
const TX_TIMEOUT_MS: u64 = 2000;
/// A bulk IN transfer that waits for the next frame however long it takes
/// (an unplug ends it).
const FOREVER: u64 = u64::MAX;

static PREFER_RNDIS: AtomicBool = AtomicBool::new(false);

/// Read the kernel command line (`usbnet=rndis` / `usbnet=ecm`).
pub fn configure(cmdline: &str) {
    for w in cmdline.split_whitespace() {
        match w {
            "usbnet=rndis" => PREFER_RNDIS.store(true, Ordering::Relaxed),
            "usbnet=ecm" => PREFER_RNDIS.store(false, Ordering::Relaxed),
            _ => {}
        }
    }
}

/// How much we want a function (higher is better), for choosing between
/// configurations and between functions of one configuration.
pub fn rank(f: &Function) -> u8 {
    let rndis = f.protocol == Protocol::Rndis;
    if rndis == PREFER_RNDIS.load(Ordering::Relaxed) { 2 } else { 1 }
}

/// The network function of a raw configuration descriptor we would bind to.
pub fn choose(config: &[u8]) -> Option<Function> {
    let mut best: Option<Function> = None;
    for f in usbnet::find(config) {
        if best.as_ref().is_none_or(|b| rank(&f) > rank(b)) {
            best = Some(f);
        }
    }
    best
}

/// The endpoints the controller must configure for `f`.
pub fn endpoints(f: &Function) -> Vec<EndpointDesc> {
    let conv = |e: &usbnet::Endpoint| EndpointDesc { address: e.address, kind: e.kind, max_packet: e.max_packet, interval: e.interval, max_burst: e.max_burst };
    let mut v = alloc::vec![conv(&f.bulk_in), conv(&f.bulk_out)];
    if let Some(n) = &f.notify {
        v.push(conv(n));
    }
    v
}

struct Shared {
    dev: Arc<Device>,
    protocol: Protocol,
    name: &'static str,
    mac: [u8; 6],
    ctl_iface: u8,
    ep_in: u8,
    ep_out: u8,
    mps_out: usize,
    notify_ep: Option<u8>,
    rx: SpinLock<VecDeque<Vec<u8>>>,
    tx: SpinLock<VecDeque<Vec<u8>>>,
    /// Wakes the transmit thread (frames queued, status to read, unplug).
    tx_wq: WaitQueue,
    link: AtomicBool,
    gone: AtomicBool,
    /// RNDIS: the device announced a response (read by the transmit thread).
    response_pending: AtomicBool,
    request_id: AtomicU32,
    rx_dropped: AtomicU64,
    tx_dropped: AtomicU64,
}

impl Shared {
    fn is_gone(&self) -> bool {
        self.gone.load(Ordering::Acquire) || self.dev.is_gone()
    }

    fn next_request(&self) -> u32 {
        self.request_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Count a dropped frame; the first few and then every power of two are logged.
    fn drop_rx(&self, why: &dyn core::fmt::Debug) {
        let n = self.rx_dropped.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 3 || n.is_power_of_two() {
            klog!("usb-net: {}: dropped a received frame ({:?}), {} so far", self.name, why, n);
        }
    }

    fn queue_rx(&self, frame: &[u8]) {
        let mut q = self.rx.lock();
        if q.len() >= RX_QUEUE {
            drop(q);
            self.drop_rx(&"receive queue full");
            return;
        }
        q.push_back(frame.to_vec());
    }

    /// Check one completed bulk IN transfer and queue its frames.
    fn deliver(&self, data: &[u8]) {
        match self.protocol {
            // A zero-length transfer ends a frame of a multiple of the packet size.
            Protocol::Ecm if data.is_empty() => return,
            Protocol::Ecm if ecm::frame_ok(data) => self.queue_rx(data),
            Protocol::Ecm => self.drop_rx(&alloc::format!("{} bytes", data.len())),
            Protocol::Rndis => {
                for p in rndis::packets(data) {
                    match p {
                        Ok(f) => self.queue_rx(f),
                        Err(e) => self.drop_rx(&e),
                    }
                }
            }
        }
        device::notify();
    }

    fn set_link(&self, up: bool) {
        if self.link.swap(up, Ordering::AcqRel) != up {
            klog!("usb-net: {}: link {}", self.name, if up { "up" } else { "down" });
            device::notify();
        }
    }

    // ---- RNDIS control channel -------------------------------------------------------

    fn send_command(&self, msg: &[u8]) -> Result<(), UsbError> {
        self.dev.control_out(RT_CLASS_IFACE_OUT, rndis::REQ_SEND_ENCAPSULATED_COMMAND, 0, self.ctl_iface as u16, msg)
    }

    /// GET_ENCAPSULATED_RESPONSE: the response bytes, empty when there is none.
    fn get_response(&self) -> Result<Vec<u8>, UsbError> {
        let mut b = alloc::vec![0u8; 4096];
        let n = self.dev.control_in(RT_CLASS_IFACE_IN, rndis::REQ_GET_ENCAPSULATED_RESPONSE, 0, self.ctl_iface as u16, &mut b)?;
        b.truncate(n);
        Ok(b)
    }

    /// Handle a message the device sent on its own (status, keep-alive).
    fn unsolicited(&self, r: &rndis::Response) {
        match *r {
            rndis::Response::Indicate { status: rndis::STATUS_MEDIA_CONNECT } => self.set_link(true),
            rndis::Response::Indicate { status: rndis::STATUS_MEDIA_DISCONNECT } => self.set_link(false),
            rndis::Response::KeepAlive { request } => {
                let _ = self.send_command(&rndis::keepalive_complete(request));
            }
            _ => {}
        }
    }

    /// Send a command and wait (polling, up to about 2 s) for the completion
    /// with its request id; other messages arriving meanwhile are handled.
    fn command(&self, msg: &[u8], request: u32) -> Result<Vec<u8>, &'static str> {
        self.send_command(msg).map_err(|_| "SEND_ENCAPSULATED_COMMAND failed")?;
        for attempt in 0..100u64 {
            if self.is_gone() {
                return Err("device gone");
            }
            let b = self.get_response().map_err(|_| "GET_ENCAPSULATED_RESPONSE failed")?;
            match rndis::parse_response(&b) {
                Ok(r) if r.request() == Some(request) && !matches!(r, rndis::Response::KeepAlive { .. }) => return Ok(b),
                Ok(r) => self.unsolicited(&r),
                Err(rndis::Error::Short) => sched::sleep_ms(attempt.min(20) + 1),
                Err(_) => return Err("malformed response"),
            }
        }
        Err("no response")
    }

    /// Read every response the device has queued (after RESPONSE_AVAILABLE).
    fn drain_responses(&self) {
        for _ in 0..16 {
            let Ok(b) = self.get_response() else { return };
            match rndis::parse_response(&b) {
                Ok(r) => self.unsolicited(&r),
                Err(rndis::Error::Short) => return,
                Err(e) => klog!("usb-net: {}: malformed status message ({:?})", self.name, e),
            }
        }
    }

    // ---- transmit --------------------------------------------------------------------

    fn send_frame(&self, buf: &DmaBuf, frame: &[u8]) {
        let len = match self.protocol {
            Protocol::Ecm => {
                buf.as_mut_slice()[..frame.len()].copy_from_slice(frame);
                frame.len()
            }
            Protocol::Rndis => {
                let m = rndis::wrap(frame);
                buf.as_mut_slice()[..m.len()].copy_from_slice(&m);
                m.len()
            }
        };
        let (first, second) = usbnet::split_transfer(len, self.mps_out);
        let mut r = self.dev.bulk(self.ep_out, buf, 0, first, TX_TIMEOUT_MS);
        if r.is_ok()
            && let Some(n) = second
        {
            r = self.dev.bulk(self.ep_out, buf, first, n, TX_TIMEOUT_MS);
        }
        match r {
            Ok(_) | Err(UsbError::Gone) => {}
            Err(e) => {
                let n = self.tx_dropped.fetch_add(1, Ordering::Relaxed) + 1;
                if n <= 3 || n.is_power_of_two() {
                    klog!("usb-net: {}: send failed ({:?}), {} dropped so far", self.name, e, n);
                }
                if e == UsbError::Stall {
                    let _ = self.dev.clear_halt(self.ep_out);
                }
            }
        }
    }

    fn tx_loop(self: Arc<Self>) {
        let Some(buf) = DmaBuf::new(TX_LEN) else { return };
        loop {
            self.tx_wq.wait_until(|| self.is_gone() || self.response_pending.load(Ordering::Acquire) || !self.tx.lock().is_empty());
            if self.is_gone() {
                break;
            }
            if self.response_pending.swap(false, Ordering::AcqRel) {
                self.drain_responses();
                if let Some(ep) = self.notify_ep {
                    self.dev.rearm_interrupt(ep);
                }
            }
            loop {
                let f = self.tx.lock().pop_front();
                let Some(f) = f else { break };
                self.send_frame(&buf, &f);
            }
        }
    }

    // ---- receive ---------------------------------------------------------------------

    fn rx_loop(self: Arc<Self>) {
        let len = if self.protocol == Protocol::Rndis { RNDIS_RX_LEN } else { ECM_RX_LEN };
        let Some(buf) = DmaBuf::new(len) else { return };
        let mut errors = 0u64;
        while !self.is_gone() {
            match self.dev.bulk(self.ep_in, &buf, 0, len, FOREVER) {
                Ok(n) => {
                    errors = 0;
                    self.deliver(&buf.as_slice()[..n.min(len)]);
                    continue;
                }
                Err(UsbError::Gone) => break,
                Err(UsbError::Stall) => {
                    let _ = self.dev.clear_halt(self.ep_in);
                }
                Err(_) => {}
            }
            errors += 1;
            if errors == 20 {
                klog!("usb-net: {}: receive keeps failing", self.name);
            }
            sched::sleep_ms(10 * errors.min(50));
        }
    }
}

/// The card as the network thread sees it.
struct UsbNet(Arc<Shared>);

impl NetDevice for UsbNet {
    fn name(&self) -> &'static str {
        self.0.name
    }
    fn mac(&self) -> [u8; 6] {
        self.0.mac
    }
    fn link_up(&self) -> bool {
        self.0.link.load(Ordering::Acquire) && !self.0.is_gone()
    }
    fn has_irq(&self) -> bool {
        // The receive thread wakes the network thread for every frame.
        true
    }
    fn can_transmit(&mut self) -> bool {
        !self.0.is_gone() && self.0.tx.lock().len() < TX_QUEUE
    }
    fn transmit(&mut self, frame: &[u8]) -> bool {
        let s = &self.0;
        if s.is_gone() || frame.len() < ecm::MIN_FRAME || frame.len() > ecm::MAX_FRAME {
            return false;
        }
        {
            let mut q = s.tx.lock();
            if q.len() >= TX_QUEUE {
                return false;
            }
            q.push_back(frame.to_vec());
        }
        s.tx_wq.wake_all();
        true
    }
    fn receive(&mut self) -> Option<Vec<u8>> {
        self.0.rx.lock().pop_front()
    }
    fn is_gone(&self) -> bool {
        self.0.is_gone()
    }
}

struct Driver(Arc<Shared>);

impl ClassDriver for Driver {
    fn detach(&self) {
        let s = &self.0;
        s.gone.store(true, Ordering::Release);
        s.tx_wq.wake_all();
        device::notify();
        klog!(
            "usb-net: {} removed ({} received frames dropped, {} sends failed)",
            s.name,
            s.rx_dropped.load(Ordering::Relaxed),
            s.tx_dropped.load(Ordering::Relaxed)
        );
    }
}

/// A locally administered address for a device that gives none.
fn local_mac(slot: u8) -> [u8; 6] {
    let mut r = [0u8; 4];
    crate::random::fill(&mut r);
    [0x02, 0x4f, slot, r[0], r[1], r[2]]
}

/// ECM: select the data alternate setting, set the packet filter, read the MAC.
fn start_ecm(dev: &Arc<Device>, f: &Function) -> Result<([u8; 6], bool), &'static str> {
    if f.data_alt != 0 {
        dev.control_out(RT_IFACE_OUT, super::REQ_SET_INTERFACE, f.data_alt as u16, f.data_iface as u16, &[]).map_err(|_| "SET_INTERFACE failed")?;
    }
    // Directed, broadcast and all multicast frames (IPv6 neighbour discovery
    // and router advertisements are multicast). The request is optional.
    let filter = ecm::FILTER_DIRECTED | ecm::FILTER_BROADCAST | ecm::FILTER_ALL_MULTICAST;
    let _ = dev.control_out(RT_CLASS_IFACE_OUT, ecm::REQ_SET_ETHERNET_PACKET_FILTER, filter, f.control_iface as u16, &[]);
    let mut mac = None;
    if f.mac_string != 0 {
        let mut b = [0u8; 64];
        // US English is the language every device with strings supports.
        if let Ok(n) = dev.control_in(RT_DEV_IN, super::REQ_GET_DESCRIPTOR, (super::DESC_STRING as u16) << 8 | f.mac_string as u16, 0x0409, &mut b) {
            mac = ecm::mac_from_string(&b[..n]);
        }
        if mac.is_none() {
            klog!("usb-net: slot {}: unreadable MAC address string {}", dev.slot, f.mac_string);
        }
    }
    // ECM devices report the link with a notification; assume it is up
    // until one says otherwise (QEMU's adapter never sends one).
    Ok((mac.unwrap_or_else(|| local_mac(dev.slot)), true))
}

/// RNDIS: initialise, read the MAC address, set the packet filter, read the link state.
fn start_rndis(s: &Shared) -> Result<([u8; 6], bool), &'static str> {
    let req = s.next_request();
    let b = s.command(&rndis::initialize(req, RNDIS_RX_LEN as u32), req)?;
    match rndis::parse_response(&b) {
        Ok(rndis::Response::Initialize { status: rndis::STATUS_SUCCESS, max_transfer, .. }) => {
            if (max_transfer as usize) < rndis::PACKET_HEADER + ecm::MAX_FRAME {
                klog!("usb-net: slot {}: device accepts transfers of only {} bytes", s.dev.slot, max_transfer);
            }
        }
        _ => return Err("REMOTE_NDIS_INITIALIZE failed"),
    }
    let mut mac = None;
    for oid in [rndis::OID_802_3_PERMANENT_ADDRESS, rndis::OID_802_3_CURRENT_ADDRESS] {
        let req = s.next_request();
        if let Ok(b) = s.command(&rndis::query(req, oid), req)
            && let Ok(rndis::Response::Query { status: rndis::STATUS_SUCCESS, data, .. }) = rndis::parse_response(&b)
            && data.len() >= 6
        {
            let m: [u8; 6] = data[..6].try_into().unwrap();
            if m[0] & 1 == 0 && m != [0; 6] {
                mac = Some(m);
                break;
            }
        }
    }
    let filter = rndis::FILTER_DIRECTED | rndis::FILTER_BROADCAST | rndis::FILTER_ALL_MULTICAST;
    let req = s.next_request();
    let b = s.command(&rndis::set(req, rndis::OID_GEN_CURRENT_PACKET_FILTER, &filter.to_le_bytes()), req)?;
    if !matches!(rndis::parse_response(&b), Ok(rndis::Response::Set { status: rndis::STATUS_SUCCESS, .. })) {
        return Err("setting the packet filter failed");
    }
    let req = s.next_request();
    let link = match s.command(&rndis::query(req, rndis::OID_GEN_MEDIA_CONNECT_STATUS), req) {
        Ok(b) => match rndis::parse_response(&b) {
            Ok(rndis::Response::Query { status: rndis::STATUS_SUCCESS, data, .. }) if data.len() >= 4 => {
                u32::from_le_bytes(data[..4].try_into().unwrap()) == rndis::MEDIA_CONNECTED
            }
            _ => true,
        },
        Err(_) => true,
    };
    Ok((mac.unwrap_or_else(|| local_mac(s.dev.slot)), link))
}

/// Bind to the network function `f` of a configured device (its endpoints
/// are configured already) and register the card.
pub fn attach(dev: &Arc<Device>, f: &Function) -> Option<Box<dyn ClassDriver>> {
    let name = match f.protocol {
        Protocol::Ecm => "usb-ecm",
        Protocol::Rndis => "usb-rndis",
    };
    let mut s = Shared {
        dev: dev.clone(),
        protocol: f.protocol,
        name,
        mac: [0; 6],
        ctl_iface: f.control_iface,
        ep_in: f.bulk_in.address,
        ep_out: f.bulk_out.address,
        mps_out: f.bulk_out.packet_size(),
        notify_ep: f.notify.map(|e| e.address),
        rx: SpinLock::named("usbnet-rx", VecDeque::new()),
        tx: SpinLock::named("usbnet-tx", VecDeque::new()),
        tx_wq: WaitQueue::new(),
        link: AtomicBool::new(false),
        gone: AtomicBool::new(false),
        response_pending: AtomicBool::new(false),
        request_id: AtomicU32::new(1),
        rx_dropped: AtomicU64::new(0),
        tx_dropped: AtomicU64::new(0),
    };
    let started = match f.protocol {
        Protocol::Ecm => start_ecm(dev, f),
        Protocol::Rndis => start_rndis(&s),
    };
    let (mac, link) = match started {
        Ok(v) => v,
        Err(e) => {
            klog!("usb-net: slot {}: {} set-up failed: {}", dev.slot, f.protocol.name(), e);
            return None;
        }
    };
    s.mac = mac;
    s.link.store(link, Ordering::Relaxed);
    let s = Arc::new(s);
    klog!(
        "usb-net: slot {}: {} adapter, interfaces {}/{} (alt {}), bulk {:#04x}/{:#04x} ({}-byte packets), {}",
        dev.slot,
        f.protocol.name(),
        f.control_iface,
        f.data_iface,
        f.data_alt,
        f.bulk_in.address,
        f.bulk_out.address,
        s.mps_out,
        if f.notify.is_some() { "with notifications" } else { "no notifications" }
    );

    // Notifications: ECM link changes; RNDIS "response available", whose
    // response the transmit thread reads (the pipe is re-armed afterwards).
    if let Some(n) = f.notify {
        let w = Arc::downgrade(&s);
        let len = n.packet_size().max(16);
        let ok = match f.protocol {
            Protocol::Ecm => dev.start_interrupt_in(
                n.address,
                len,
                Arc::new(move |b: &[u8]| {
                    if let Some(s) = w.upgrade()
                        && let Some(ecm::Notification::Connection(up)) = ecm::parse_notification(b)
                    {
                        s.set_link(up);
                    }
                }),
            ),
            Protocol::Rndis => dev.start_interrupt_in_manual(
                n.address,
                len,
                Arc::new(move |b: &[u8]| {
                    let Some(s) = w.upgrade() else { return };
                    if b.len() >= 4 && u32::from_le_bytes([b[0], b[1], b[2], b[3]]) == rndis::NOTIFY_RESPONSE_AVAILABLE {
                        s.response_pending.store(true, Ordering::Release);
                        s.tx_wq.wake_all();
                    } else if let Some(ep) = s.notify_ep {
                        s.dev.rearm_interrupt(ep);
                    }
                }),
            ),
        };
        if !ok {
            klog!("usb-net: slot {}: notifications unavailable", dev.slot);
        }
    }

    let (r, t) = (s.clone(), s.clone());
    sched::spawn_kernel("usbnet-rx", move || r.rx_loop());
    sched::spawn_kernel("usbnet-tx", move || t.tx_loop());
    device::register(Box::new(UsbNet(s.clone())));
    Some(Box::new(Driver(s)))
}
