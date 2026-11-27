//! Remote NDIS messages (Microsoft Remote NDIS specification 1.0): building
//! the host's control messages, parsing the device's responses, and the
//! `REMOTE_NDIS_PACKET_MSG` wrapper around each Ethernet frame on the bulk
//! pipes. All fields are 32-bit little endian.

use alloc::vec::Vec;

use crate::ecm::{MAX_FRAME, MIN_FRAME};

/// Class requests to the control interface (CDC 1.2, table 19).
pub const REQ_SEND_ENCAPSULATED_COMMAND: u8 = 0x00;
pub const REQ_GET_ENCAPSULATED_RESPONSE: u8 = 0x01;

/// Message types; a device's completion has bit 31 set.
pub const MSG_PACKET: u32 = 0x0000_0001;
pub const MSG_INITIALIZE: u32 = 0x0000_0002;
pub const MSG_HALT: u32 = 0x0000_0003;
pub const MSG_QUERY: u32 = 0x0000_0004;
pub const MSG_SET: u32 = 0x0000_0005;
pub const MSG_RESET: u32 = 0x0000_0006;
pub const MSG_INDICATE_STATUS: u32 = 0x0000_0007;
pub const MSG_KEEPALIVE: u32 = 0x0000_0008;
pub const CMPLT: u32 = 0x8000_0000;

pub const STATUS_SUCCESS: u32 = 0;
pub const STATUS_MEDIA_CONNECT: u32 = 0x4001_000b;
pub const STATUS_MEDIA_DISCONNECT: u32 = 0x4001_000c;

/// Object identifiers used by the driver.
pub const OID_GEN_MEDIA_CONNECT_STATUS: u32 = 0x0001_0114;
pub const OID_GEN_CURRENT_PACKET_FILTER: u32 = 0x0001_010e;
pub const OID_802_3_PERMANENT_ADDRESS: u32 = 0x0101_0101;
pub const OID_802_3_CURRENT_ADDRESS: u32 = 0x0101_0102;
/// OID_GEN_MEDIA_CONNECT_STATUS values.
pub const MEDIA_CONNECTED: u32 = 0;

/// NDIS packet filter bits.
pub const FILTER_DIRECTED: u32 = 0x01;
pub const FILTER_MULTICAST: u32 = 0x02;
pub const FILTER_ALL_MULTICAST: u32 = 0x04;
pub const FILTER_BROADCAST: u32 = 0x08;

/// The notification the device sends when a response is ready.
pub const NOTIFY_RESPONSE_AVAILABLE: u32 = 0x0000_0001;

/// Size of the `REMOTE_NDIS_PACKET_MSG` header (11 fields).
pub const PACKET_HEADER: usize = 44;

fn put(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn get(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Build a message: type, length, then the fields.
fn message(kind: u32, fields: &[u32], data: &[u8]) -> Vec<u8> {
    let len = 8 + fields.len() * 4 + data.len();
    let mut v = Vec::with_capacity(len);
    put(&mut v, kind);
    put(&mut v, len as u32);
    for &f in fields {
        put(&mut v, f);
    }
    v.extend_from_slice(data);
    v
}

/// REMOTE_NDIS_INITIALIZE_MSG: protocol version 1.0 and the largest
/// transfer the host accepts from the device.
pub fn initialize(request: u32, max_transfer: u32) -> Vec<u8> {
    message(MSG_INITIALIZE, &[request, 1, 0, max_transfer], &[])
}

/// REMOTE_NDIS_QUERY_MSG for `oid` with no input buffer.
pub fn query(request: u32, oid: u32) -> Vec<u8> {
    message(MSG_QUERY, &[request, oid, 0, 0, 0], &[])
}

/// REMOTE_NDIS_SET_MSG: the information buffer follows the header; its
/// offset counts from the request id field (byte 8), so it is 20.
pub fn set(request: u32, oid: u32, data: &[u8]) -> Vec<u8> {
    message(MSG_SET, &[request, oid, data.len() as u32, 20, 0], data)
}

/// REMOTE_NDIS_KEEPALIVE_CMPLT answering the device's keep-alive.
pub fn keepalive_complete(request: u32) -> Vec<u8> {
    message(MSG_KEEPALIVE | CMPLT, &[request, STATUS_SUCCESS], &[])
}

/// REMOTE_NDIS_HALT_MSG.
pub fn halt(request: u32) -> Vec<u8> {
    message(MSG_HALT, &[request], &[])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Fewer bytes than a header.
    Short,
    /// MessageLength smaller than the message type needs, or past the data.
    BadLength,
    /// A data offset/length pointing outside the message.
    BadOffset,
    /// An unexpected message type on the data pipe.
    BadType(u32),
    /// A frame smaller than an Ethernet header or larger than 1514 bytes.
    BadFrame(usize),
}

/// A message from the device on the control channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response<'a> {
    Initialize {
        request: u32,
        status: u32,
        max_packets: u32,
        max_transfer: u32,
        alignment: u32,
    },
    Query {
        request: u32,
        status: u32,
        data: &'a [u8],
    },
    Set {
        request: u32,
        status: u32,
    },
    Reset {
        status: u32,
    },
    KeepAliveComplete {
        request: u32,
        status: u32,
    },
    /// REMOTE_NDIS_INDICATE_STATUS_MSG, e.g. media connect / disconnect.
    Indicate {
        status: u32,
    },
    /// The device asks whether the host is still there.
    KeepAlive {
        request: u32,
    },
    Unknown(u32),
}

impl Response<'_> {
    /// The request id a completion answers.
    pub fn request(&self) -> Option<u32> {
        match *self {
            Response::Initialize { request, .. }
            | Response::Query { request, .. }
            | Response::Set { request, .. }
            | Response::KeepAliveComplete { request, .. }
            | Response::KeepAlive { request } => Some(request),
            _ => None,
        }
    }
}

/// Parse one encapsulated response.
pub fn parse_response(b: &[u8]) -> Result<Response<'_>, Error> {
    let (Some(kind), Some(len)) = (get(b, 0), get(b, 4)) else { return Err(Error::Short) };
    let len = len as usize;
    if len < 8 || len > b.len() {
        return Err(Error::BadLength);
    }
    let m = &b[..len];
    let need = |n: usize| if len >= n { Ok(()) } else { Err(Error::BadLength) };
    let f = |off: usize| get(m, off).unwrap_or(0);
    Ok(match kind {
        k if k == MSG_INITIALIZE | CMPLT => {
            need(44)?;
            Response::Initialize { request: f(8), status: f(12), max_packets: f(32), max_transfer: f(36), alignment: f(40) }
        }
        k if k == MSG_QUERY | CMPLT => {
            need(24)?;
            let (n, off) = (f(16) as usize, f(20) as usize);
            let data = if n == 0 {
                &m[..0]
            } else {
                let start = off.checked_add(8).ok_or(Error::BadOffset)?;
                let end = start.checked_add(n).ok_or(Error::BadOffset)?;
                if start < 24 || end > len {
                    return Err(Error::BadOffset);
                }
                &m[start..end]
            };
            Response::Query { request: f(8), status: f(12), data }
        }
        k if k == MSG_SET | CMPLT => {
            need(16)?;
            Response::Set { request: f(8), status: f(12) }
        }
        k if k == MSG_RESET | CMPLT => {
            need(16)?;
            Response::Reset { status: f(8) }
        }
        k if k == MSG_KEEPALIVE | CMPLT => {
            need(16)?;
            Response::KeepAliveComplete { request: f(8), status: f(12) }
        }
        MSG_INDICATE_STATUS => {
            need(12)?;
            Response::Indicate { status: f(8) }
        }
        MSG_KEEPALIVE => {
            need(12)?;
            Response::KeepAlive { request: f(8) }
        }
        k => Response::Unknown(k),
    })
}

/// Wrap an Ethernet frame in a REMOTE_NDIS_PACKET_MSG (data right after the
/// header: DataOffset 36, counted from byte 8).
pub fn wrap(frame: &[u8]) -> Vec<u8> {
    let mut v = message(MSG_PACKET, &[(PACKET_HEADER - 8) as u32, frame.len() as u32, 0, 0, 0, 0, 0, 0, 0], frame);
    debug_assert_eq!(v.len(), PACKET_HEADER + frame.len());
    v.shrink_to_fit();
    v
}

/// The frames in one bulk IN transfer, which may hold several packet
/// messages back to back. Trailing zero bytes (padding some devices add so a
/// transfer does not end on a packet boundary) end the list; anything else
/// that is not a well-formed packet message ends it with an error. A frame
/// of impossible size inside a well-formed message is reported and skipped.
pub fn packets(buf: &[u8]) -> Packets<'_> {
    Packets { buf, pos: 0, done: false }
}

pub struct Packets<'a> {
    buf: &'a [u8],
    pos: usize,
    done: bool,
}

impl<'a> Iterator for Packets<'a> {
    type Item = Result<&'a [u8], Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let buf = self.buf;
        let rest = &buf[self.pos.min(buf.len())..];
        if rest.iter().all(|&b| b == 0) {
            self.done = true;
            return None;
        }
        let mut fail = |e| {
            self.done = true;
            Some(Err(e))
        };
        let (Some(kind), Some(len)) = (get(rest, 0), get(rest, 4)) else { return fail(Error::Short) };
        if kind != MSG_PACKET {
            return fail(Error::BadType(kind));
        }
        let len = len as usize;
        if len < PACKET_HEADER || len > rest.len() {
            return fail(Error::BadLength);
        }
        let (off, n) = (get(rest, 8).unwrap_or(0) as usize, get(rest, 12).unwrap_or(0) as usize);
        let Some(start) = off.checked_add(8) else { return fail(Error::BadOffset) };
        let Some(end) = start.checked_add(n) else { return fail(Error::BadOffset) };
        if start < PACKET_HEADER || end > len {
            return fail(Error::BadOffset);
        }
        self.pos += len;
        if !(MIN_FRAME..=MAX_FRAME).contains(&n) {
            return Some(Err(Error::BadFrame(n)));
        }
        Some(Ok(&rest[start..end]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    #[test]
    fn host_messages() {
        assert_eq!(initialize(1, 0x4000), le(&[2, 24, 1, 1, 0, 0x4000]));
        assert_eq!(query(2, OID_802_3_PERMANENT_ADDRESS), le(&[4, 28, 2, 0x0101_0101, 0, 0, 0]));
        let mut s = le(&[5, 32, 3, OID_GEN_CURRENT_PACKET_FILTER, 4, 20, 0]);
        s.extend_from_slice(&0x0du32.to_le_bytes());
        assert_eq!(set(3, OID_GEN_CURRENT_PACKET_FILTER, &0x0du32.to_le_bytes()), s);
        assert_eq!(keepalive_complete(9), le(&[0x8000_0008, 16, 9, 0]));
        assert_eq!(halt(4), le(&[3, 12, 4]));
    }

    #[test]
    fn responses() {
        let init = le(&[0x8000_0002, 52, 1, 0, 1, 0, 1, 0, 1, 1558, 0, 0, 0]);
        assert_eq!(parse_response(&init), Ok(Response::Initialize { request: 1, status: 0, max_packets: 1, max_transfer: 1558, alignment: 0 }));
        let mut q = le(&[0x8000_0004, 30, 2, 0, 6, 16]);
        q.extend_from_slice(&[0x52, 0x54, 0, 0x12, 0x34, 0x56]);
        assert_eq!(parse_response(&q), Ok(Response::Query { request: 2, status: 0, data: &[0x52, 0x54, 0, 0x12, 0x34, 0x56] }));
        assert_eq!(parse_response(&le(&[0x8000_0005, 16, 3, 0])), Ok(Response::Set { request: 3, status: 0 }));
        assert_eq!(parse_response(&le(&[7, 20, STATUS_MEDIA_DISCONNECT, 0, 0])), Ok(Response::Indicate { status: STATUS_MEDIA_DISCONNECT }));
        assert_eq!(parse_response(&le(&[8, 12, 77])), Ok(Response::KeepAlive { request: 77 }));
        assert_eq!(parse_response(&le(&[0x8000_0006, 16, 0, 0])), Ok(Response::Reset { status: 0 }));
        assert_eq!(parse_response(&le(&[0x1234, 8])), Ok(Response::Unknown(0x1234)));
        // A trailing byte past MessageLength is ignored.
        let mut padded = le(&[0x8000_0005, 16, 3, 0]);
        padded.push(0);
        assert_eq!(parse_response(&padded), Ok(Response::Set { request: 3, status: 0 }));
    }

    #[test]
    fn bad_responses() {
        // QEMU answers an empty response with a single zero byte.
        assert_eq!(parse_response(&[0]), Err(Error::Short));
        assert_eq!(parse_response(&le(&[0x8000_0005])), Err(Error::Short));
        // MessageLength smaller than the header, past the data, too small for the type.
        assert_eq!(parse_response(&le(&[0x8000_0005, 4, 3, 0])), Err(Error::BadLength));
        assert_eq!(parse_response(&le(&[0x8000_0005, 64, 3, 0])), Err(Error::BadLength));
        assert_eq!(parse_response(&le(&[0x8000_0002, 16, 1, 0])), Err(Error::BadLength));
        assert_eq!(parse_response(&le(&[0x8000_0005, 12, 3])), Err(Error::BadLength));
        // Query data outside the message, overlapping the header, offsets that overflow.
        assert_eq!(parse_response(&le(&[0x8000_0004, 24, 2, 0, 6, 16])), Err(Error::BadOffset));
        assert_eq!(parse_response(&le(&[0x8000_0004, 30, 2, 0, 6, 0, 0, 0])), Err(Error::BadOffset));
        assert_eq!(parse_response(&le(&[0x8000_0004, 24, 2, 0, 0xffff_ffff, 0xffff_fff8])), Err(Error::BadOffset));
        assert_eq!(parse_response(&le(&[0x8000_0004, 24, 2, 0, 1, 0xffff_ffff])), Err(Error::BadOffset));
        // A query with no data may give any offset.
        assert_eq!(parse_response(&le(&[0x8000_0004, 24, 2, 0, 0, 999])), Ok(Response::Query { request: 2, status: 0, data: &[] }));
    }

    fn frame(n: usize, fill: u8) -> Vec<u8> {
        vec![fill; n]
    }

    #[test]
    fn packets_round_trip() {
        let a = frame(60, 1);
        let b = frame(1514, 2);
        let mut buf = wrap(&a);
        buf.extend(wrap(&b));
        buf.push(0); // padding byte
        let got: Vec<_> = packets(&buf).collect();
        assert_eq!(got, vec![Ok(&a[..]), Ok(&b[..])]);
        assert_eq!(wrap(&a).len(), PACKET_HEADER + 60);
        assert_eq!(packets(&[]).count(), 0);
        assert_eq!(packets(&[0; 64]).count(), 0);
    }

    #[test]
    fn hostile_packets_are_dropped() {
        let good = wrap(&frame(100, 7));
        let with = |off: usize, v: u32| {
            let mut m = good.clone();
            m[off..off + 4].copy_from_slice(&v.to_le_bytes());
            m
        };
        let first = |m: &[u8]| packets(m).next().map(|r| r.map(|f| f.len()));
        // A control message on the data pipe.
        assert_eq!(first(&with(0, 0x8000_0005)), Some(Err(Error::BadType(0x8000_0005))));
        // MessageLength 0 (would loop forever), below the header, past the transfer.
        assert_eq!(first(&with(4, 0)), Some(Err(Error::BadLength)));
        assert_eq!(first(&with(4, 43)), Some(Err(Error::BadLength)));
        assert_eq!(first(&with(4, 145)), Some(Err(Error::BadLength)));
        assert_eq!(first(&with(4, u32::MAX)), Some(Err(Error::BadLength)));
        // Data running past the message, starting inside the header, overflowing.
        assert_eq!(first(&with(12, 101)), Some(Err(Error::BadOffset)));
        assert_eq!(first(&with(8, 0)), Some(Err(Error::BadOffset)));
        assert_eq!(first(&with(8, u32::MAX)), Some(Err(Error::BadOffset)));
        assert_eq!(first(&with(12, u32::MAX)), Some(Err(Error::BadOffset)));
        // Frames too small or too large inside a well-formed message are
        // skipped and the next message is still read.
        let mut two = wrap(&frame(10, 1));
        two.extend(wrap(&frame(60, 2)));
        let got: Vec<_> = packets(&two).collect();
        assert_eq!(got, vec![Err(Error::BadFrame(10)), Ok(&frame(60, 2)[..])]);
        assert_eq!(first(&wrap(&frame(1515, 0))), Some(Err(Error::BadFrame(1515))));
        // Trailing garbage after a good message ends the list with an error.
        let mut tail = good.clone();
        tail.extend_from_slice(&[1, 2, 3]);
        let got: Vec<_> = packets(&tail).collect();
        assert_eq!(got.len(), 2);
        assert!(got[0].is_ok());
        assert_eq!(got[1], Err(Error::Short));
        // Every truncation and every single-byte change: no panic, and
        // nothing returned lies outside the buffer or is of illegal size.
        for n in 0..good.len() {
            for p in packets(&good[..n]).flatten() {
                assert!((MIN_FRAME..=MAX_FRAME).contains(&p.len()));
            }
        }
        for i in 0..good.len() {
            for v in [0u8, 1, 0x7f, 0x80, 0xff] {
                let mut m = good.clone();
                m[i] = v;
                assert!(packets(&m).count() <= 2);
            }
        }
    }
}
