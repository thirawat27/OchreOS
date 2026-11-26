//! USB hub class driver: USB 2.0 hubs (full- or high-speed, single or
//! multiple transaction translators) and USB 3.x SuperSpeed hubs.
//!
//! Attaching a hub (on the xHCI worker thread, from `Xhci::enumerate`):
//!
//! 1. [`configure`] reads the hub descriptor (after SET_HUB_DEPTH on USB 3
//!    hubs, and after selecting the multi-TT alternate setting on high-speed
//!    hubs that have one) and stores a [`HubState`] on the device, so the
//!    following Configure Endpoint command marks the slot as a hub (number
//!    of ports, TT think time, MTT).
//! 2. [`start`] switches on port power, waits for power-good, arms the
//!    status-change interrupt pipe and queues a scan of every port.
//!
//! The interrupt pipe completes with a bitmap of changed ports (bit 0 is the
//! hub itself). Its callback runs on the xHCI event thread and only queues
//! the bitmap as work; the worker then runs [`handle_change`], which reads
//! and acknowledges each port's status, resets newly connected ports and
//! enumerates the device behind them (with the right route string, root port
//! and transaction translator), or removes the subtree of a port that was
//! disconnected. The pipe is re-armed only after the changes were handled,
//! so a hub that keeps reporting the same change cannot flood the event ring.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::xhci::{ClassDriver, Device, Location, PortState, Xhci};
use super::{InterfaceDesc, Speed, UsbError};
use crate::sched;

// ---- class requests and features ---------------------------------------------

/// bmRequestType: class request to the hub (device recipient).
const RT_HUB_IN: u8 = 0xa0;
const RT_HUB_OUT: u8 = 0x20;
/// bmRequestType: class request to a hub port ("other" recipient).
const RT_PORT_IN: u8 = 0xa3;
const RT_PORT_OUT: u8 = 0x23;

const REQ_SET_HUB_DEPTH: u8 = 12;

const DESC_HUB: u8 = 0x29;
const DESC_SS_HUB: u8 = 0x2a;

// Port features (USB 2.0 table 11-17, USB 3.2 table 10-9).
const PORT_RESET: u16 = 4;
const PORT_POWER: u16 = 8;
const C_PORT_CONNECTION: u16 = 16;
const C_PORT_ENABLE: u16 = 17;
const C_PORT_SUSPEND: u16 = 18;
const C_PORT_OVER_CURRENT: u16 = 19;
const C_PORT_RESET: u16 = 20;
const C_PORT_LINK_STATE: u16 = 25;
const C_PORT_CONFIG_ERROR: u16 = 26;
const C_BH_PORT_RESET: u16 = 29;
const BH_PORT_RESET: u16 = 28;

// Hub features.
const C_HUB_LOCAL_POWER: u16 = 0;
const C_HUB_OVER_CURRENT: u16 = 1;

// wPortStatus bits.
const ST_CONNECTION: u16 = 1 << 0;
const ST_ENABLE: u16 = 1 << 1;
const ST_OVER_CURRENT: u16 = 1 << 3;
const ST_RESET: u16 = 1 << 4;
const ST_LOW_SPEED: u16 = 1 << 9; // USB 2 only
const ST_HIGH_SPEED: u16 = 1 << 10; // USB 2 only

// wPortChange bits.
const CH_CONNECTION: u16 = 1 << 0;
const CH_OVER_CURRENT: u16 = 1 << 3;
const CH_RESET: u16 = 1 << 4;
const CH_BH_RESET: u16 = 1 << 5; // USB 3 only

/// The xHCI route string has 4 bits per tier, so ports above 15 cannot be
/// addressed; it also limits the tree to five hubs below the root port.
const MAX_PORTS: u8 = 15;
pub const MAX_DEPTH: u8 = 5;

/// Interface class 09: hub.
pub fn matches(i: &InterfaceDesc) -> bool {
    i.class == 0x09
}

// ---- state ----------------------------------------------------------------------

/// What the xHCI driver keeps about a configured hub.
pub struct HubState {
    /// SuperSpeed hub (USB 3 port status layout, SET_HUB_DEPTH).
    pub usb3: bool,
    pub nports: u8,
    /// TT think time (wHubCharacteristics bits 5..6) for the slot context.
    pub ttt: u8,
    /// The hub runs one transaction translator per port.
    pub mtt: bool,
    /// Time from power-on to power-good (ms).
    power_on_ms: u64,
    /// Status-change interrupt endpoint.
    intr_ep: u8,
    /// Port state, indexed by port number (entry 0 unused).
    pub ports: Vec<PortState>,
}

#[derive(Clone, Copy, Debug, Default)]
struct PortStatus {
    status: u16,
    change: u16,
}

fn port_status(dev: &Device, port: u8) -> Result<PortStatus, UsbError> {
    let mut b = [0u8; 4];
    let n = dev.control_in(RT_PORT_IN, super::REQ_GET_STATUS, 0, port as u16, &mut b)?;
    if n < 4 {
        return Err(UsbError::Failed(0));
    }
    Ok(PortStatus { status: u16::from_le_bytes([b[0], b[1]]), change: u16::from_le_bytes([b[2], b[3]]) })
}

fn set_port_feature(dev: &Device, port: u8, feature: u16) -> Result<(), UsbError> {
    dev.control_out(RT_PORT_OUT, super::REQ_SET_FEATURE, feature, port as u16, &[])
}

fn clear_port_feature(dev: &Device, port: u8, feature: u16) -> Result<(), UsbError> {
    dev.control_out(RT_PORT_OUT, super::REQ_CLEAR_FEATURE, feature, port as u16, &[])
}

/// Speed of the device on a port, from the port status.
fn port_speed(st: u16, usb3: bool) -> Speed {
    if usb3 {
        // Bits 10..12: 0 = 5 Gb/s; anything faster is SuperSpeedPlus.
        if (st >> 10) & 7 == 0 { Speed::Super } else { Speed::SuperPlus }
    } else if st & ST_LOW_SPEED != 0 {
        Speed::Low
    } else if st & ST_HIGH_SPEED != 0 {
        Speed::High
    } else {
        Speed::Full
    }
}

// ---- attach -----------------------------------------------------------------------

/// Read the hub descriptor and record the hub on `dev` (before its endpoints
/// are configured, so the slot context describes a hub).
pub fn configure(dev: &Arc<Device>, i: &InterfaceDesc) -> Result<(), &'static str> {
    let usb3 = matches!(dev.speed, Speed::Super | Speed::SuperPlus);
    if dev.loc.depth >= MAX_DEPTH {
        return Err("hub nested too deep (more than five tiers)");
    }
    let intr_ep = i.find_ep(super::KIND_INTERRUPT, true).ok_or("hub has no status-change endpoint")?.address;

    // A high-speed hub with a TT per port must have that mode selected.
    let mut mtt = false;
    if dev.speed == Speed::High
        && let Some(alt) = i.mtt_alt
    {
        mtt = dev.control_out(super::RT_IFACE_OUT, super::REQ_SET_INTERFACE, alt as u16, i.number as u16, &[]).is_ok();
    }
    if usb3 {
        // Tells the hub which nibble of the route string is its own.
        dev.control_out(RT_HUB_OUT, REQ_SET_HUB_DEPTH, dev.loc.depth as u16, 0, &[]).map_err(|_| "SET_HUB_DEPTH failed")?;
    }
    let ty = if usb3 { DESC_SS_HUB } else { DESC_HUB };
    let mut b = [0u8; 16];
    let n = dev
        .control_in(RT_HUB_IN, super::REQ_GET_DESCRIPTOR, (ty as u16) << 8, 0, &mut b)
        .map_err(|_| "GET_DESCRIPTOR(hub) failed")?;
    if n < 7 || b[1] != ty {
        return Err("bad hub descriptor");
    }
    let mut nports = b[2];
    let chars = u16::from_le_bytes([b[3], b[4]]);
    let power_on_ms = (b[5] as u64 * 2).max(100);
    if nports > MAX_PORTS {
        klog!("usb-hub: slot {}: {} ports, only the first {} are usable", dev.slot, nports, MAX_PORTS);
        nports = MAX_PORTS;
    }
    let ttt = if dev.speed == Speed::High { ((chars >> 5) & 3) as u8 } else { 0 };
    klog!(
        "usb-hub: {} slot {}: {} {} hub, {} ports, {}{}power-on {} ms",
        dev.loc.path(),
        dev.slot,
        dev.speed.name(),
        if usb3 { "USB 3" } else { "USB 2" },
        nports,
        if dev.speed == Speed::High { if mtt { "multi-TT, " } else { "single TT, " } } else { "" },
        match chars & 3 {
            0 => "ganged power, ",
            1 => "per-port power, ",
            _ => "",
        },
        power_on_ms
    );
    let ports = alloc::vec![PortState::Empty; nports as usize + 1];
    *dev.hub.lock() = Some(HubState { usb3, nports, ttt, mtt, power_on_ms, intr_ep, ports });
    Ok(())
}

/// Nothing to undo: the xHCI driver removes the hub's subtree itself.
struct HubDriver;

impl ClassDriver for HubDriver {
    fn detach(&self) {}
}

/// Power the ports, arm the status-change pipe and queue a scan of all ports.
pub fn start(hc: &'static Xhci, dev: &Arc<Device>) -> Option<Box<dyn ClassDriver>> {
    let (nports, power_on_ms, intr_ep) = {
        let h = dev.hub.lock();
        let h = h.as_ref()?;
        (h.nports, h.power_on_ms, h.intr_ep)
    };
    for p in 1..=nports {
        if let Err(e) = set_port_feature(dev, p, PORT_POWER) {
            klog!("usb-hub: slot {} port {}: power on failed ({:?})", dev.slot, p, e);
        }
    }
    sched::sleep_ms(power_on_ms);
    let len = (nports as usize + 8) / 8;
    let slot = dev.slot;
    let cb = Arc::new(move |r: &[u8]| {
        let mut bits = 0u32;
        for (i, &b) in r.iter().take(4).enumerate() {
            bits |= (b as u32) << (i * 8);
        }
        hc.queue_hub_change(slot, bits);
    });
    if !dev.start_interrupt_in_manual(intr_ep, len, cb) {
        klog!("usb-hub: slot {}: cannot start the status-change pipe", dev.slot);
    }
    // Ports that were connected before power-on may not report a change.
    hc.queue_hub_change(slot, ((1u32 << (nports + 1)) - 1) & !1);
    Some(Box::new(HubDriver))
}

// ---- port changes (worker thread) -------------------------------------------------

/// Handle the changes in `bits` (bit n = port n, bit 0 = the hub itself),
/// then re-arm the status-change pipe.
pub fn handle_change(hc: &'static Xhci, dev: &Arc<Device>, bits: u32) {
    let Some((nports, usb3, intr_ep)) = dev.hub.lock().as_ref().map(|h| (h.nports, h.usb3, h.intr_ep)) else {
        return;
    };
    if bits & 1 != 0 {
        hub_status(dev);
    }
    for p in 1..=nports {
        if bits & (1 << p) != 0 && !dev.is_gone() {
            handle_port(hc, dev, p, usb3);
        }
    }
    if !dev.is_gone() {
        dev.rearm_interrupt(intr_ep);
    }
}

/// Acknowledge hub-wide changes (local power, over-current).
fn hub_status(dev: &Device) {
    let mut b = [0u8; 4];
    if let Ok(4) = dev.control_in(RT_HUB_IN, super::REQ_GET_STATUS, 0, 0, &mut b) {
        let change = u16::from_le_bytes([b[2], b[3]]);
        if change & 2 != 0 {
            klog!("usb-hub: slot {}: over-current condition", dev.slot);
        }
        for (bit, f) in [(1u16, C_HUB_LOCAL_POWER), (2, C_HUB_OVER_CURRENT)] {
            if change & bit != 0 {
                let _ = dev.control_out(RT_HUB_OUT, super::REQ_CLEAR_FEATURE, f, 0, &[]);
            }
        }
    }
}

fn port_state(dev: &Device, p: u8) -> PortState {
    dev.hub.lock().as_ref().and_then(|h| h.ports.get(p as usize).copied()).unwrap_or(PortState::Empty)
}

fn set_port_state(dev: &Device, p: u8, s: PortState) {
    if let Some(slot) = dev.hub.lock().as_mut().and_then(|h| h.ports.get_mut(p as usize)) {
        *slot = s;
    }
}

/// Acknowledge every change bit set in `change`.
fn ack_changes(dev: &Device, p: u8, change: u16, usb3: bool) {
    let map: &[(u16, u16)] = if usb3 {
        &[(0, C_PORT_CONNECTION), (3, C_PORT_OVER_CURRENT), (4, C_PORT_RESET), (5, C_BH_PORT_RESET), (6, C_PORT_LINK_STATE), (7, C_PORT_CONFIG_ERROR)]
    } else {
        &[(0, C_PORT_CONNECTION), (1, C_PORT_ENABLE), (2, C_PORT_SUSPEND), (3, C_PORT_OVER_CURRENT), (4, C_PORT_RESET)]
    };
    for &(bit, f) in map {
        if change & (1 << bit) != 0 {
            let _ = clear_port_feature(dev, p, f);
        }
    }
}

fn handle_port(hc: &'static Xhci, dev: &Arc<Device>, p: u8, usb3: bool) {
    let Ok(st) = port_status(dev, p) else { return };
    ack_changes(dev, p, st.change, usb3);
    if st.change & CH_OVER_CURRENT != 0 && st.status & ST_OVER_CURRENT != 0 {
        klog!("usb-hub: {}.{}: over-current", dev.loc.path(), p);
    }
    let connected = st.status & ST_CONNECTION != 0;
    if port_state(dev, p) != PortState::Empty && (!connected || st.change & CH_CONNECTION != 0) {
        detach_port(hc, dev, p);
    }
    if connected && port_state(dev, p) == PortState::Empty && !attach_port(hc, dev, p, usb3) {
        if port_state(dev, p) == PortState::Empty {
            set_port_state(dev, p, PortState::Failed);
        }
    }
}

/// Remove whatever is behind port `p` (a device, or a hub and its subtree).
fn detach_port(hc: &'static Xhci, dev: &Device, p: u8) {
    let state = port_state(dev, p);
    set_port_state(dev, p, PortState::Empty);
    if let PortState::Device(slot) = state {
        hc.detach_slot(slot);
    }
}

/// Wait until a port reset finished; returns the final port status.
fn wait_reset(dev: &Device, p: u8, bh: bool) -> Option<PortStatus> {
    let deadline = crate::hal::now_ns() + 800_000_000;
    loop {
        sched::sleep_ms(10);
        let st = port_status(dev, p).ok()?;
        let done = if bh { st.change & CH_BH_RESET != 0 } else { st.change & CH_RESET != 0 || st.status & ST_RESET == 0 };
        if done && st.status & ST_RESET == 0 {
            return Some(st);
        }
        if crate::hal::now_ns() >= deadline {
            return None;
        }
    }
}

/// Reset the port and enumerate the device on it.
fn attach_port(hc: &'static Xhci, dev: &Arc<Device>, p: u8, usb3: bool) -> bool {
    sched::sleep_ms(100); // connect debounce (USB 2.0 7.1.7.3)
    let Ok(mut st) = port_status(dev, p) else { return false };
    if st.status & ST_CONNECTION == 0 {
        return true;
    }
    let path = alloc::format!("{}.{}", dev.loc.path(), p);
    if !usb3 || st.status & ST_ENABLE == 0 {
        // USB 2 ports are enabled by a reset; USB 3 ports normally train on
        // their own and only need one (a warm reset first) when they did not.
        let feature = if usb3 { BH_PORT_RESET } else { PORT_RESET };
        if set_port_feature(dev, p, feature).is_err() {
            klog!("usb-hub: {}: reset request failed", path);
            return false;
        }
        let Some(s) = wait_reset(dev, p, usb3) else {
            klog!("usb-hub: {}: reset timed out", path);
            return false;
        };
        ack_changes(dev, p, s.change, usb3);
        sched::sleep_ms(10); // reset recovery
        match port_status(dev, p) {
            Ok(s) => st = s,
            Err(_) => return false,
        }
    }
    if st.status & ST_ENABLE == 0 {
        klog!("usb-hub: {}: port not enabled after reset (status {:#x})", path, st.status);
        return false;
    }
    let speed = port_speed(st.status, usb3);
    let Some(loc) = child_location(dev, p, speed) else {
        klog!("usb-hub: {}: too many hub tiers, device ignored", path);
        return false;
    };
    let parent = dev.clone();
    match hc.enumerate(loc, speed, &move |slot| set_port_state(&parent, p, PortState::Device(slot))) {
        Ok(()) => true,
        Err(e) => {
            klog!("usb: {}: enumeration failed: {}", path, e);
            detach_port(hc, dev, p); // frees the slot if one was enabled
            set_port_state(dev, p, PortState::Failed);
            false
        }
    }
}

/// Where a device on port `p` of hub `hub` sits: route string, root port and
/// the transaction translator that serves it.
fn child_location(hub: &Device, p: u8, speed: Speed) -> Option<Location> {
    let depth = hub.loc.depth;
    if depth >= MAX_DEPTH {
        return None;
    }
    let mtt = hub.hub.lock().as_ref().is_some_and(|h| h.mtt);
    let tt = match speed {
        // Low/full-speed devices are reached through the TT of the nearest
        // high-speed hub upstream (none if the path is full-speed all along).
        Speed::Low | Speed::Full if hub.speed == Speed::High => Some((hub.slot, p, mtt)),
        Speed::Low | Speed::Full => hub.loc.tt,
        _ => None,
    };
    Some(Location {
        root_port: hub.loc.root_port,
        route: hub.loc.route | ((p.min(MAX_PORTS) as u32) << (4 * depth as u32)),
        depth: depth + 1,
        parent: Some((hub.slot, p)),
        tt,
    })
}
