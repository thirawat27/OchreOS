//! CDC Ethernet Control Model: class requests, notifications, the MAC
//! address string and frame checks (CDC ECM subclass specification 1.2).

/// SET_ETHERNET_PACKET_FILTER (ECM 1.2, section 6.2.4), to the control interface.
pub const REQ_SET_ETHERNET_PACKET_FILTER: u8 = 0x43;
/// Packet filter bits (ECM 1.2, table 8).
pub const FILTER_PROMISCUOUS: u16 = 1 << 0;
pub const FILTER_ALL_MULTICAST: u16 = 1 << 1;
pub const FILTER_DIRECTED: u16 = 1 << 2;
pub const FILTER_BROADCAST: u16 = 1 << 3;
pub const FILTER_MULTICAST: u16 = 1 << 4;

/// Smallest frame (an Ethernet header) and largest one (1500 bytes of
/// payload); ECM frames carry no frame check sequence.
pub const MIN_FRAME: usize = 14;
pub const MAX_FRAME: usize = 1514;

/// Whether a received transfer is a frame we may hand to the stack.
pub fn frame_ok(f: &[u8]) -> bool {
    (MIN_FRAME..=MAX_FRAME).contains(&f.len())
}

/// The MAC address in an iMACAddress string descriptor: twelve hexadecimal
/// digits in UTF-16LE, most significant first (ECM 1.2, section 5.4).
pub fn mac_from_string(desc: &[u8]) -> Option<[u8; 6]> {
    if desc.len() < 2 || desc[1] != 3 {
        return None;
    }
    let len = (desc[0] as usize).min(desc.len());
    if len < 2 + 24 {
        return None;
    }
    let mut mac = [0u8; 6];
    for i in 0..12 {
        let c = u16::from_le_bytes([desc[2 + 2 * i], desc[3 + 2 * i]]);
        let v = char::from_u32(c as u32)?.to_digit(16)? as u8;
        mac[i / 2] |= if i % 2 == 0 { v << 4 } else { v };
    }
    // A multicast or all-zero address is not a station address.
    if mac[0] & 1 != 0 || mac == [0; 6] {
        return None;
    }
    Some(mac)
}

/// A notification from the interrupt endpoint (CDC 1.2, section 6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notification {
    /// NETWORK_CONNECTION: the link is up (true) or down.
    Connection(bool),
    /// CONNECTION_SPEED_CHANGE: downstream and upstream bit rates.
    Speed {
        down: u32,
        up: u32,
    },
    /// RESPONSE_AVAILABLE: an encapsulated response can be read.
    ResponseAvailable,
    Other(u8),
}

/// Parse a notification: an 8-byte setup-like header (bmRequestType A1,
/// bNotification, wValue, wIndex, wLength) and wLength bytes of data.
pub fn parse_notification(b: &[u8]) -> Option<Notification> {
    if b.len() < 8 || b[0] != 0xa1 {
        return None;
    }
    let value = u16::from_le_bytes([b[2], b[3]]);
    let len = u16::from_le_bytes([b[6], b[7]]) as usize;
    if b.len() < 8 + len {
        return None;
    }
    Some(match b[1] {
        0x00 => Notification::Connection(value != 0),
        0x01 => Notification::ResponseAvailable,
        0x2a if len >= 8 => {
            let down = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
            let up = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
            Notification::Speed { down, up }
        }
        0x2a => return None,
        n => Notification::Other(n),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(s: &str) -> Vec<u8> {
        let mut d = vec![0, 3];
        for c in s.encode_utf16() {
            d.extend_from_slice(&c.to_le_bytes());
        }
        d[0] = d.len() as u8;
        d
    }

    #[test]
    fn mac_strings() {
        assert_eq!(mac_from_string(&string("405400123457")), Some([0x40, 0x54, 0x00, 0x12, 0x34, 0x57]));
        assert_eq!(mac_from_string(&string("02aBcDeF0102")), Some([0x02, 0xab, 0xcd, 0xef, 0x01, 0x02]));
        // Too short, not hex, not a string descriptor, multicast, zero, bLength cut short.
        assert_eq!(mac_from_string(&string("40540012345")), None);
        assert_eq!(mac_from_string(&string("40540012345g")), None);
        assert_eq!(mac_from_string(&string("4054 0012345")), None);
        let mut d = string("405400123457");
        d[1] = 2;
        assert_eq!(mac_from_string(&d), None);
        assert_eq!(mac_from_string(&string("ffffffffffff")), None);
        assert_eq!(mac_from_string(&string("000000000000")), None);
        let mut d = string("405400123457");
        d[0] = 10;
        assert_eq!(mac_from_string(&d), None);
        assert_eq!(mac_from_string(&[]), None);
        assert_eq!(mac_from_string(&[26]), None);
        // Fullwidth digits are not hexadecimal digits.
        assert_eq!(mac_from_string(&string("４05400123457")), None);
    }

    #[test]
    fn notifications() {
        assert_eq!(parse_notification(&[0xa1, 0, 1, 0, 0, 0, 0, 0]), Some(Notification::Connection(true)));
        assert_eq!(parse_notification(&[0xa1, 0, 0, 0, 0, 0, 0, 0]), Some(Notification::Connection(false)));
        assert_eq!(parse_notification(&[0xa1, 1, 0, 0, 0, 0, 0, 0]), Some(Notification::ResponseAvailable));
        let mut s = vec![0xa1, 0x2a, 0, 0, 0, 0, 8, 0];
        s.extend_from_slice(&100_000_000u32.to_le_bytes());
        s.extend_from_slice(&10_000_000u32.to_le_bytes());
        assert_eq!(parse_notification(&s), Some(Notification::Speed { down: 100_000_000, up: 10_000_000 }));
        // Speed change without its data, a length past the end, wrong request type, short.
        assert_eq!(parse_notification(&[0xa1, 0x2a, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(parse_notification(&s[..12]), None);
        assert_eq!(parse_notification(&[0x21, 0, 1, 0, 0, 0, 0, 0]), None);
        assert_eq!(parse_notification(&[0xa1, 0, 1]), None);
        assert_eq!(parse_notification(&[0xa1, 0x99, 0, 0, 0, 0, 0, 0]), Some(Notification::Other(0x99)));
    }

    #[test]
    fn frame_sizes() {
        assert!(!frame_ok(&[]));
        assert!(!frame_ok(&[0; 13]));
        assert!(frame_ok(&[0; 14]));
        assert!(frame_ok(&[0; 1514]));
        assert!(!frame_ok(&[0; 1515]));
    }
}
