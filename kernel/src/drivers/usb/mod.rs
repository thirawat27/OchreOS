//! USB: xHCI host controller driver plus hub, HID, mass-storage and network
//! (CDC-ECM, RNDIS) class drivers.
//!
//! The host controller driver (`xhci`) enumerates devices on its root hub
//! ports and, through the hub class driver (`hub`), on the ports of external
//! USB 2 / USB 3 hubs (nested up to the five tiers the xHCI route string
//! allows). It parses each device's configuration descriptor and hands every
//! interface a class driver claims to that driver (`hub`, `hid`, `storage`,
//! `net`; a network function spans a control and a data interface). Of a
//! device with several configurations the one our drivers handle best is
//! chosen.
//! Class drivers talk to their device through [`xhci::Device`]: control
//! transfers on EP0, bulk transfers and interrupt-IN pipes.

pub mod hid;
pub mod hub;
pub mod net;
pub mod storage;
pub mod xhci;

use alloc::vec::Vec;

// ---- standard requests and descriptor types ---------------------------------

pub const REQ_GET_STATUS: u8 = 0x00;
pub const REQ_CLEAR_FEATURE: u8 = 0x01;
pub const REQ_SET_FEATURE: u8 = 0x03;
pub const REQ_SET_CONFIGURATION: u8 = 0x09;
pub const REQ_SET_INTERFACE: u8 = 0x0b;
pub const REQ_GET_DESCRIPTOR: u8 = 0x06;

pub const DESC_DEVICE: u8 = 1;
pub const DESC_CONFIG: u8 = 2;
pub const DESC_STRING: u8 = 3;
pub const DESC_INTERFACE: u8 = 4;
pub const DESC_ENDPOINT: u8 = 5;
pub const DESC_HID: u8 = 0x21;
pub const DESC_REPORT: u8 = 0x22;

/// bmRequestType values.
pub const RT_DEV_IN: u8 = 0x80;
pub const RT_DEV_OUT: u8 = 0x00;
pub const RT_IFACE_IN: u8 = 0x81;
pub const RT_IFACE_OUT: u8 = 0x01;
pub const RT_EP_OUT: u8 = 0x02;
pub const RT_CLASS_IFACE_IN: u8 = 0xa1;
pub const RT_CLASS_IFACE_OUT: u8 = 0x21;

/// Feature selector for CLEAR_FEATURE on an endpoint.
pub const FEATURE_ENDPOINT_HALT: u16 = 0;

/// Errors reported by transfers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbError {
    /// The endpoint returned STALL (it has been reset on the host side).
    Stall,
    /// No completion within the timeout (the transfer has been aborted).
    Timeout,
    /// The device was unplugged.
    Gone,
    /// Any other xHCI completion code.
    Failed(u8),
}

/// Device speed as reported by the root hub port (xHCI PORTSC encoding).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Full = 1,
    Low = 2,
    High = 3,
    Super = 4,
    SuperPlus = 5,
}

impl Speed {
    pub fn from_portsc(v: u32) -> Option<Speed> {
        Some(match v {
            1 => Speed::Full,
            2 => Speed::Low,
            3 => Speed::High,
            4 => Speed::Super,
            5 => Speed::SuperPlus,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Speed::Full => "full-speed",
            Speed::Low => "low-speed",
            Speed::High => "high-speed",
            Speed::Super => "SuperSpeed",
            Speed::SuperPlus => "SuperSpeed+",
        }
    }
    /// Default EP0 max packet size before the device descriptor is read.
    pub fn default_mps0(self) -> u16 {
        match self {
            Speed::Low | Speed::Full => 8,
            Speed::High => 64,
            Speed::Super | Speed::SuperPlus => 512,
        }
    }
}

// ---- descriptors -----------------------------------------------------------

/// The fields of the device descriptor we use.
#[derive(Clone, Copy, Debug, Default)]
pub struct DeviceDesc {
    pub usb_version: u16,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub vendor: u16,
    pub product: u16,
    /// bNumConfigurations.
    pub num_configs: u8,
}

impl DeviceDesc {
    pub fn parse(b: &[u8]) -> Option<DeviceDesc> {
        if b.len() < 18 || b[1] != DESC_DEVICE {
            return None;
        }
        Some(DeviceDesc {
            usb_version: u16::from_le_bytes([b[2], b[3]]),
            class: b[4],
            subclass: b[5],
            protocol: b[6],
            vendor: u16::from_le_bytes([b[8], b[9]]),
            product: u16::from_le_bytes([b[10], b[11]]),
            num_configs: b[17],
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct EndpointDesc {
    /// bEndpointAddress: number in bits 0..3, bit 7 set for IN.
    pub address: u8,
    /// Transfer type: 0 control, 1 isochronous, 2 bulk, 3 interrupt.
    pub kind: u8,
    pub max_packet: u16,
    pub interval: u8,
    /// bMaxBurst from the SuperSpeed companion descriptor (0 otherwise).
    pub max_burst: u8,
}

impl EndpointDesc {
    pub fn is_in(&self) -> bool {
        self.address & 0x80 != 0
    }
    /// xHCI device context index: EP0 is 1, endpoint n is 2n (OUT) / 2n+1 (IN).
    pub fn dci(&self) -> usize {
        dci(self.address)
    }
}

/// Device context index of endpoint address `addr`.
pub fn dci(addr: u8) -> usize {
    let n = (addr & 0xf) as usize;
    if n == 0 { 1 } else { n * 2 + (addr >> 7) as usize }
}

pub const KIND_BULK: u8 = 2;
pub const KIND_INTERRUPT: u8 = 3;

#[derive(Clone, Debug)]
pub struct InterfaceDesc {
    pub number: u8,
    pub alt: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub endpoints: Vec<EndpointDesc>,
    /// Length of the HID report descriptor (from the HID class descriptor).
    pub hid_report_len: u16,
    /// Hubs: the alternate setting that selects multiple transaction
    /// translators (interface protocol 2), if the hub offers one.
    pub mtt_alt: Option<u8>,
}

impl InterfaceDesc {
    /// First endpoint of the given transfer type and direction.
    pub fn find_ep(&self, kind: u8, dir_in: bool) -> Option<EndpointDesc> {
        self.endpoints.iter().find(|e| e.kind == kind && e.is_in() == dir_in).copied()
    }
}

#[derive(Clone, Debug, Default)]
pub struct ConfigDesc {
    pub value: u8,
    pub interfaces: Vec<InterfaceDesc>,
}

impl ConfigDesc {
    /// Parse a full configuration descriptor (with all its sub-descriptors).
    /// Only alternate setting 0 of each interface is kept.
    pub fn parse(b: &[u8]) -> Option<ConfigDesc> {
        if b.len() < 9 || b[1] != DESC_CONFIG {
            return None;
        }
        let total = (u16::from_le_bytes([b[2], b[3]]) as usize).min(b.len());
        let mut cfg = ConfigDesc { value: b[5], interfaces: Vec::new() };
        let mut i = b[0] as usize;
        let mut cur: Option<InterfaceDesc> = None;
        while i + 2 <= total {
            let len = b[i] as usize;
            if len < 2 || i + len > total {
                break;
            }
            let d = &b[i..i + len];
            match d[1] {
                DESC_INTERFACE if len >= 9 => {
                    if let Some(c) = cur.take() {
                        cfg.interfaces.push(c);
                    }
                    cur = Some(InterfaceDesc {
                        number: d[2],
                        alt: d[3],
                        class: d[5],
                        subclass: d[6],
                        protocol: d[7],
                        endpoints: Vec::new(),
                        hid_report_len: 0,
                        mtt_alt: None,
                    });
                }
                DESC_ENDPOINT if len >= 7 => {
                    if let Some(c) = cur.as_mut() {
                        c.endpoints.push(EndpointDesc {
                            address: d[2],
                            kind: d[3] & 3,
                            max_packet: u16::from_le_bytes([d[4], d[5]]),
                            interval: d[6],
                            max_burst: 0,
                        });
                    }
                }
                0x30 if len >= 6 => {
                    // SuperSpeed endpoint companion: applies to the previous endpoint.
                    if let Some(e) = cur.as_mut().and_then(|c| c.endpoints.last_mut()) {
                        e.max_burst = d[2];
                    }
                }
                DESC_HID if len >= 9 => {
                    if let Some(c) = cur.as_mut() {
                        // bNumDescriptors entries of (type, length) start at offset 6.
                        let n = d[5] as usize;
                        for k in 0..n {
                            let o = 6 + k * 3;
                            if o + 3 <= len && d[o] == DESC_REPORT {
                                c.hid_report_len = u16::from_le_bytes([d[o + 1], d[o + 2]]);
                            }
                        }
                    }
                }
                _ => {}
            }
            i += len;
        }
        if let Some(c) = cur.take() {
            cfg.interfaces.push(c);
        }
        // A high-speed hub with several transaction translators announces
        // them as an alternate setting with protocol 2.
        let mtt: Vec<(u8, u8)> = cfg.interfaces.iter().filter(|f| f.alt != 0 && f.class == 0x09 && f.protocol == 2).map(|f| (f.number, f.alt)).collect();
        for (number, alt) in mtt {
            if let Some(f) = cfg.interfaces.iter_mut().find(|f| f.number == number && f.alt == 0) {
                f.mtt_alt = Some(alt);
            }
        }
        cfg.interfaces.retain(|f| f.alt == 0);
        Some(cfg)
    }
}

/// Human-readable name of a USB class code.
pub fn class_name(class: u8) -> &'static str {
    match class {
        0x00 => "per-interface",
        0x01 => "audio",
        0x02 => "CDC",
        0x03 => "HID",
        0x07 => "printer",
        0x08 => "mass storage",
        0x09 => "hub",
        0x0a => "CDC data",
        0x0e => "video",
        0xe0 => "wireless",
        0xef => "misc",
        0xff => "vendor",
        _ => "other",
    }
}
