//! USB network adapters, the parts that need no hardware: finding a network
//! function in a configuration descriptor, and the framing of the two
//! protocols the kernel's driver speaks.
//!
//! * CDC Ethernet Control Model (ECM), from the USB Class Definitions for
//!   Communications Devices 1.2 and its ECM subclass specification 1.2: a
//!   communications interface (class 02, subclass 06) with an Ethernet
//!   networking functional descriptor, and a data interface (class 0A) whose
//!   alternate setting 1 carries a bulk IN and a bulk OUT endpoint. Each
//!   Ethernet frame is one USB transfer that ends with a short packet. See
//!   [`ecm`].
//! * Remote NDIS (RNDIS), from Microsoft's Remote NDIS specification 1.0:
//!   control messages go through SEND_ENCAPSULATED_COMMAND /
//!   GET_ENCAPSULATED_RESPONSE on the control interface, each frame on the
//!   bulk pipes is wrapped in a `REMOTE_NDIS_PACKET_MSG`. Android phones
//!   use it for USB tethering. See [`rndis`].
//!
//! Everything read from a device is checked: descriptors that run past the
//! configuration, zero lengths, missing endpoints, data offsets outside a
//! message and frames of impossible size are refused, never trusted.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod ecm;
pub mod rndis;

use alloc::vec::Vec;

/// Descriptor types (USB 2.0, table 9-5; CDC 1.2, table 12).
const DESC_CONFIG: u8 = 2;
const DESC_INTERFACE: u8 = 4;
const DESC_ENDPOINT: u8 = 5;
const DESC_SS_COMPANION: u8 = 0x30;
const DESC_CS_INTERFACE: u8 = 0x24;
/// Functional descriptor subtypes (CDC 1.2, table 13).
const FD_UNION: u8 = 0x06;
const FD_ETHERNET: u8 = 0x0f;

pub const KIND_BULK: u8 = 2;
pub const KIND_INTERRUPT: u8 = 3;
/// Interface class of the data interface (CDC 1.2, table 6).
pub const CLASS_CDC_DATA: u8 = 0x0a;

/// One endpoint descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// bEndpointAddress: number in bits 0..3, bit 7 set for IN.
    pub address: u8,
    /// Transfer type: 0 control, 1 isochronous, 2 bulk, 3 interrupt.
    pub kind: u8,
    /// wMaxPacketSize as found (bits 11..12 hold extra transactions).
    pub max_packet: u16,
    pub interval: u8,
    /// bMaxBurst of the SuperSpeed companion descriptor (0 without one).
    pub max_burst: u8,
}

impl Endpoint {
    pub fn is_in(&self) -> bool {
        self.address & 0x80 != 0
    }
    /// Bytes per packet.
    pub fn packet_size(&self) -> usize {
        (self.max_packet & 0x7ff) as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Ecm,
    Rndis,
}

impl Protocol {
    pub fn name(self) -> &'static str {
        match self {
            Protocol::Ecm => "CDC-ECM",
            Protocol::Rndis => "RNDIS",
        }
    }
}

/// A network function: what the driver needs to bind to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    pub protocol: Protocol,
    /// The communications (control) interface.
    pub control_iface: u8,
    /// The data interface and the alternate setting with the bulk pipes.
    pub data_iface: u8,
    pub data_alt: u8,
    pub bulk_in: Endpoint,
    pub bulk_out: Endpoint,
    /// Interrupt IN endpoint for notifications, if the device has one.
    pub notify: Option<Endpoint>,
    /// ECM: index of the string descriptor holding the MAC address (0: none).
    pub mac_string: u8,
    /// ECM: wMaxSegmentSize (0 when not given).
    pub max_segment: u16,
}

/// One interface alternate setting with what follows it.
#[derive(Clone, Debug, Default)]
struct Alt {
    number: u8,
    alt: u8,
    class: u8,
    subclass: u8,
    protocol: u8,
    endpoints: Vec<Endpoint>,
    /// Union functional descriptor: the data (subordinate) interfaces.
    union: Option<(u8, Vec<u8>)>,
    /// Ethernet networking functional descriptor: (iMACAddress, wMaxSegmentSize).
    ether: Option<(u8, u16)>,
}

/// Every interface alternate setting of a configuration descriptor. Stops at
/// the first descriptor that is too short or runs past the end.
fn alts(config: &[u8]) -> Vec<Alt> {
    let mut out: Vec<Alt> = Vec::new();
    if config.len() < 9 || config[1] != DESC_CONFIG || (config[0] as usize) < 9 {
        return out;
    }
    let total = (u16::from_le_bytes([config[2], config[3]]) as usize).min(config.len());
    let mut i = config[0] as usize;
    while i + 2 <= total {
        let len = config[i] as usize;
        if len < 2 || i + len > total {
            break;
        }
        let d = &config[i..i + len];
        match d[1] {
            DESC_INTERFACE if len >= 9 => out.push(Alt { number: d[2], alt: d[3], class: d[5], subclass: d[6], protocol: d[7], ..Alt::default() }),
            DESC_ENDPOINT if len >= 7 => {
                if let Some(a) = out.last_mut() {
                    a.endpoints.push(Endpoint { address: d[2], kind: d[3] & 3, max_packet: u16::from_le_bytes([d[4], d[5]]), interval: d[6], max_burst: 0 });
                }
            }
            DESC_SS_COMPANION if len >= 6 => {
                if let Some(e) = out.last_mut().and_then(|a| a.endpoints.last_mut()) {
                    e.max_burst = d[2].min(15);
                }
            }
            DESC_CS_INTERFACE if len >= 3 => {
                if let Some(a) = out.last_mut() {
                    match d[2] {
                        FD_UNION if len >= 5 => a.union = Some((d[3], d[4..].to_vec())),
                        FD_ETHERNET if len >= 13 => a.ether = Some((d[3], u16::from_le_bytes([d[8], d[9]]))),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        i += len;
    }
    out
}

/// The protocol of a communications interface, by class, subclass and
/// protocol: ECM is 02.06.00; RNDIS shows up as 02.02.FF (ACM with a vendor
/// protocol, as Microsoft's specification has it), E0.01.03 (wireless
/// controller, Android) or EF.04.01 (miscellaneous).
fn control_protocol(a: &Alt) -> Option<Protocol> {
    match (a.class, a.subclass, a.protocol) {
        (0x02, 0x06, 0x00) => Some(Protocol::Ecm),
        (0x02, 0x02, 0xff) | (0xe0, 0x01, 0x03) | (0xef, 0x04, 0x01) => Some(Protocol::Rndis),
        _ => None,
    }
}

fn first_ep(a: &Alt, kind: u8, dir_in: bool) -> Option<Endpoint> {
    a.endpoints.iter().find(|e| e.kind == kind && e.is_in() == dir_in && e.packet_size() > 0).copied()
}

/// The network functions in a configuration descriptor (with all its
/// subordinate descriptors), in the order their control interfaces appear.
/// A function needs its data interface (named by the union descriptor, or
/// the interface after the control one) with an alternate setting holding a
/// bulk IN and a bulk OUT endpoint of non-zero packet size.
pub fn find(config: &[u8]) -> Vec<Function> {
    let all = alts(config);
    let mut out = Vec::new();
    for c in all.iter().filter(|a| a.alt == 0) {
        let Some(protocol) = control_protocol(c) else { continue };
        let data_iface = match &c.union {
            Some((master, slaves)) if *master == c.number && !slaves.is_empty() => slaves[0],
            _ => match c.number.checked_add(1) {
                Some(n) => n,
                None => continue,
            },
        };
        if data_iface == c.number {
            continue;
        }
        let data = all
            .iter()
            .filter(|a| a.number == data_iface && a.class == CLASS_CDC_DATA)
            .find_map(|a| Some((a.alt, first_ep(a, KIND_BULK, true)?, first_ep(a, KIND_BULK, false)?)));
        let Some((data_alt, bulk_in, bulk_out)) = data else { continue };
        let notify = first_ep(c, KIND_INTERRUPT, true).filter(|e| e.packet_size() >= 8);
        let (mac_string, max_segment) = c.ether.unwrap_or((0, 0));
        out.push(Function { protocol, control_iface: c.number, data_iface, data_alt, bulk_in, bulk_out, notify, mac_string, max_segment });
    }
    out
}

/// How to send one frame of `len` bytes on a bulk OUT pipe with `mps`-byte
/// packets so that it ends with a short packet, as both protocols require:
/// the whole packets first, then the remainder, or a zero-length packet when
/// there is none. Returns (first transfer, optional second transfer).
///
/// On the wire this is the same as one transfer followed by a zero-length
/// packet where needed; doing it as two transfers also suits emulated
/// devices that only look at the end of each host transfer.
pub fn split_transfer(len: usize, mps: usize) -> (usize, Option<usize>) {
    if mps == 0 || len < mps {
        return (len, None);
    }
    match len % mps {
        0 => (len, Some(0)),
        r => (len - r, Some(r)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a configuration descriptor from its sub-descriptors.
    pub(crate) fn config(parts: &[&[u8]]) -> Vec<u8> {
        let mut body: Vec<u8> = parts.iter().flat_map(|p| p.iter().copied()).collect();
        let total = (9 + body.len()) as u16;
        let mut c = vec![9, DESC_CONFIG, total as u8, (total >> 8) as u8, 2, 1, 0, 0x80, 50];
        c.append(&mut body);
        c
    }
    fn iface(n: u8, alt: u8, neps: u8, class: u8, sub: u8, proto: u8) -> Vec<u8> {
        vec![9, DESC_INTERFACE, n, alt, neps, class, sub, proto, 0]
    }
    fn ep(addr: u8, kind: u8, mps: u16, interval: u8) -> Vec<u8> {
        vec![7, DESC_ENDPOINT, addr, kind, mps as u8, (mps >> 8) as u8, interval]
    }
    fn union(master: u8, slave: u8) -> Vec<u8> {
        vec![5, DESC_CS_INTERFACE, FD_UNION, master, slave]
    }
    fn ether(mac: u8) -> Vec<u8> {
        vec![13, DESC_CS_INTERFACE, FD_ETHERNET, mac, 0, 0, 0, 0, 0xea, 0x05, 0, 0, 0]
    }

    /// The layout of an ECM adapter: data interface alt 0 empty, alt 1 with the pipes.
    fn ecm_config() -> Vec<u8> {
        config(&[
            &iface(0, 0, 1, 2, 6, 0),
            &[5, 0x24, 0x00, 0x10, 0x01], // header functional descriptor
            &union(0, 1),
            &ether(3),
            &ep(0x81, 3, 16, 9),
            &iface(1, 0, 0, 0x0a, 0, 0),
            &iface(1, 1, 2, 0x0a, 0, 0),
            &ep(0x82, 2, 64, 0),
            &ep(0x02, 2, 64, 0),
        ])
    }

    fn rndis_config(class: (u8, u8, u8)) -> Vec<u8> {
        config(&[
            &iface(0, 0, 1, class.0, class.1, class.2),
            &union(0, 1),
            &ep(0x81, 3, 8, 1),
            &iface(1, 0, 2, 0x0a, 0, 0),
            &ep(0x82, 2, 512, 0),
            &[6, DESC_SS_COMPANION, 3, 0, 0, 0],
            &ep(0x03, 2, 512, 0),
        ])
    }

    #[test]
    fn finds_ecm() {
        let f = find(&ecm_config());
        assert_eq!(f.len(), 1);
        let f = &f[0];
        assert_eq!(f.protocol, Protocol::Ecm);
        assert_eq!((f.control_iface, f.data_iface, f.data_alt), (0, 1, 1));
        assert_eq!((f.bulk_in.address, f.bulk_out.address), (0x82, 0x02));
        assert_eq!(f.notify.map(|e| e.address), Some(0x81));
        assert_eq!((f.mac_string, f.max_segment), (3, 1514));
    }

    #[test]
    fn finds_rndis_in_every_class_form() {
        for class in [(0x02, 0x02, 0xff), (0xe0, 0x01, 0x03), (0xef, 0x04, 0x01)] {
            let f = find(&rndis_config(class));
            assert_eq!(f.len(), 1, "{class:?}");
            assert_eq!(f[0].protocol, Protocol::Rndis);
            assert_eq!((f[0].data_iface, f[0].data_alt), (1, 0));
            assert_eq!(f[0].bulk_in.max_burst, 3);
            assert_eq!(f[0].bulk_in.packet_size(), 512);
            assert_eq!(f[0].mac_string, 0);
        }
    }

    #[test]
    fn data_interface_without_union_is_the_next_one() {
        let c = config(&[&iface(4, 0, 0, 2, 6, 0), &iface(5, 0, 2, 0x0a, 0, 0), &ep(0x83, 2, 64, 0), &ep(0x04, 2, 64, 0)]);
        let f = find(&c);
        assert_eq!((f[0].control_iface, f[0].data_iface), (4, 5));
        assert_eq!(f[0].notify, None);
    }

    #[test]
    fn other_devices_are_not_network_adapters() {
        // Mass storage, HID, a CDC ACM modem (02.02.01) and a vendor interface.
        let storage = config(&[&iface(0, 0, 2, 8, 6, 0x50), &ep(0x81, 2, 512, 0), &ep(0x02, 2, 512, 0)]);
        let hid = config(&[&iface(0, 0, 1, 3, 1, 1), &[9, 0x21, 0x11, 1, 0, 1, 0x22, 63, 0], &ep(0x81, 3, 8, 10)]);
        let acm = config(&[&iface(0, 0, 1, 2, 2, 1), &union(0, 1), &ep(0x81, 3, 16, 9), &iface(1, 0, 2, 0x0a, 0, 0), &ep(0x82, 2, 64, 0), &ep(0x02, 2, 64, 0)]);
        let vendor = config(&[&iface(0, 0, 2, 0xff, 0xff, 0xff), &ep(0x81, 2, 64, 0), &ep(0x02, 2, 64, 0)]);
        for c in [storage, hid, acm, vendor] {
            assert!(find(&c).is_empty());
        }
    }

    #[test]
    fn incomplete_functions_are_refused() {
        // ECM control interface with no data interface at all.
        assert!(find(&config(&[&iface(0, 0, 1, 2, 6, 0), &ether(3), &ep(0x81, 3, 16, 9)])).is_empty());
        // Data interface with only alt 0 (no endpoints).
        assert!(find(&config(&[&iface(0, 0, 0, 2, 6, 0), &iface(1, 0, 0, 0x0a, 0, 0)])).is_empty());
        // Two IN endpoints, no OUT.
        assert!(find(&config(&[&iface(0, 0, 0, 2, 6, 0), &iface(1, 1, 2, 0x0a, 0, 0), &ep(0x82, 2, 64, 0), &ep(0x83, 2, 64, 0)])).is_empty());
        // Interrupt endpoints instead of bulk ones.
        assert!(find(&config(&[&iface(0, 0, 0, 2, 6, 0), &iface(1, 1, 2, 0x0a, 0, 0), &ep(0x82, 3, 64, 1), &ep(0x02, 3, 64, 1)])).is_empty());
        // Zero packet size.
        assert!(find(&config(&[&iface(0, 0, 0, 2, 6, 0), &iface(1, 1, 2, 0x0a, 0, 0), &ep(0x82, 2, 0, 0), &ep(0x02, 2, 64, 0)])).is_empty());
        // Data interface of the wrong class.
        assert!(find(&config(&[&iface(0, 0, 0, 2, 6, 0), &iface(1, 1, 2, 0x08, 6, 0x50), &ep(0x82, 2, 64, 0), &ep(0x02, 2, 64, 0)])).is_empty());
        // A union naming the control interface itself as data interface.
        assert!(find(&config(&[&iface(0, 0, 2, 2, 6, 0), &union(0, 0), &ep(0x82, 2, 64, 0), &ep(0x02, 2, 64, 0)])).is_empty());
        // Interface 255 has no next interface.
        assert!(find(&config(&[&iface(255, 0, 0, 2, 6, 0)])).is_empty());
    }

    #[test]
    fn a_notification_endpoint_too_small_is_ignored() {
        let c = config(&[&iface(0, 0, 1, 2, 6, 0), &ep(0x81, 3, 4, 9), &iface(1, 1, 2, 0x0a, 0, 0), &ep(0x82, 2, 64, 0), &ep(0x02, 2, 64, 0)]);
        assert_eq!(find(&c)[0].notify, None);
    }

    #[test]
    fn malformed_descriptors_never_panic() {
        let good = ecm_config();
        // Every truncation, also with the total length left as it was.
        for n in 0..good.len() {
            let _ = find(&good[..n]);
        }
        // Total length claiming more than there is, or less than the header.
        let mut c = good.clone();
        c[2] = 0xff;
        c[3] = 0xff;
        assert_eq!(find(&c).len(), 1);
        c[2] = 3;
        c[3] = 0;
        assert!(find(&c).is_empty());
        // A zero-length descriptor stops the walk (no endless loop).
        let mut z = good.clone();
        z[9] = 0;
        assert!(find(&z).is_empty());
        // A descriptor running past the end.
        let mut long = good.clone();
        let last = long.len() - 7;
        long[last] = 200;
        assert!(find(&long).is_empty(), "the last endpoint is cut, so the OUT pipe is missing");
        // Every single-byte change.
        for i in 0..good.len() {
            for v in [0u8, 1, 2, 0x24, 0x7f, 0x80, 0xff] {
                let mut m = good.clone();
                m[i] = v;
                let _ = find(&m);
            }
        }
        // Not a configuration descriptor; header with bLength < 9.
        assert!(find(&[18, 1, 0, 2, 0, 0, 0, 64, 0]).is_empty());
        let mut h = good.clone();
        h[0] = 2;
        assert!(find(&h).is_empty());
    }

    #[test]
    fn transfers_end_with_a_short_packet() {
        assert_eq!(split_transfer(60, 64), (60, None));
        assert_eq!(split_transfer(64, 64), (64, Some(0)));
        assert_eq!(split_transfer(342, 64), (320, Some(22)));
        assert_eq!(split_transfer(1514, 512), (1024, Some(490)));
        assert_eq!(split_transfer(1024, 512), (1024, Some(0)));
        assert_eq!(split_transfer(100, 0), (100, None));
    }
}
