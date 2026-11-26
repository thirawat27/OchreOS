//! A blocking TLS client stream over any byte transport, driving rustls's unbuffered
//! (no_std) connection state machine.

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use pki_types::ServerName;
use rustls::client::UnbufferedClientConnection;
use rustls::unbuffered::{ConnectionState, EncodeError, EncryptError, UnbufferedStatus};
use rustls::{ClientConfig, ProtocolVersion};

use crate::Error;

/// A connected, reliable byte stream (a TCP socket).
pub trait Transport {
    /// Send some bytes; returns how many were sent (at least one), or a negative error code.
    fn send(&mut self, data: &[u8]) -> Result<usize, isize>;
    /// Receive into `buf`; 0 means the peer closed the connection.
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, isize>;
}

/// Largest single TLS record on the wire (header + 2^14 payload + expansion).
const RECORD_MAX: usize = 5 + 16384 + 2048;
/// Incoming buffer limit: one handshake message (a long certificate chain) must fit.
const INCOMING_MAX: usize = 1 << 20;

/// The negotiated parameters of an established connection.
#[derive(Clone, Copy, Debug)]
pub struct SessionInfo {
    /// "TLS 1.3" or "TLS 1.2".
    pub version: &'static str,
    /// IANA cipher suite name, e.g. "TLS13_AES_128_GCM_SHA256".
    pub suite: &'static str,
}

/// What `step` needs the caller to do next.
enum Next {
    /// Handshake complete and nothing buffered: data may be written (or read from the peer).
    Ready,
    /// The connection needs more bytes from the peer.
    NeedData,
    /// The peer sent close_notify (or closed after it).
    PeerClosed,
    /// Made progress (encoded/sent records, decrypted data): call `step` again.
    Again,
}

/// A TLS client connection. Reads and writes block until done.
pub struct TlsStream<T: Transport> {
    io: T,
    conn: UnbufferedClientConnection,
    /// Ciphertext received but not yet processed (`incoming[..in_len]`).
    incoming: Vec<u8>,
    in_len: usize,
    /// Ciphertext encoded but not yet sent.
    outgoing: Vec<u8>,
    out_len: usize,
    /// Decrypted application data not yet returned (`plain[plain_pos..]`).
    plain: Vec<u8>,
    plain_pos: usize,
    peer_closed: bool,
    /// The transport hit end-of-file.
    eof: bool,
}

impl<T: Transport> TlsStream<T> {
    /// Perform the TLS handshake with `host` over `io`. `host` may be a DNS name or an IP
    /// address; the server certificate must be valid for it.
    pub fn connect(config: Arc<ClientConfig>, host: &str, io: T) -> Result<Self, Error> {
        let name = ServerName::try_from(host).map_err(|_| Error::BadName)?.to_owned();
        let conn = UnbufferedClientConnection::new(config, name).map_err(Error::Tls)?;
        let mut s = TlsStream {
            io,
            conn,
            incoming: vec![0; RECORD_MAX],
            in_len: 0,
            outgoing: vec![0; RECORD_MAX],
            out_len: 0,
            plain: Vec::new(),
            plain_pos: 0,
            peer_closed: false,
            eof: false,
        };
        loop {
            match s.step()? {
                Next::Ready => return Ok(s),
                Next::Again => {}
                Next::NeedData => s.fill(true)?,
                Next::PeerClosed => return Err(Error::Closed),
            }
        }
    }

    /// Protocol version and cipher suite.
    pub fn info(&self) -> SessionInfo {
        let version = match self.conn.protocol_version() {
            Some(ProtocolVersion::TLSv1_3) => "TLS 1.3",
            Some(ProtocolVersion::TLSv1_2) => "TLS 1.2",
            _ => "TLS",
        };
        let suite = self.conn.negotiated_cipher_suite().and_then(|s| s.suite().as_str()).unwrap_or("?");
        SessionInfo { version, suite }
    }

    /// Read decrypted data; returns 0 at the end of the stream.
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        loop {
            if self.plain_pos < self.plain.len() {
                let n = buf.len().min(self.plain.len() - self.plain_pos);
                buf[..n].copy_from_slice(&self.plain[self.plain_pos..self.plain_pos + n]);
                self.plain_pos += n;
                if self.plain_pos == self.plain.len() {
                    self.plain.clear();
                    self.plain_pos = 0;
                }
                return Ok(n);
            }
            if self.peer_closed || self.eof {
                return Ok(0);
            }
            match self.step()? {
                Next::Again => {}
                Next::PeerClosed => self.peer_closed = true,
                // Established and idle: wait for more records from the server.
                Next::Ready | Next::NeedData => self.fill(false)?,
            }
        }
    }

    /// Read until the end of the stream or until `limit` bytes were collected.
    pub fn read_to_end(&mut self, limit: usize) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        let mut buf = vec![0u8; 16 * 1024];
        while out.len() < limit {
            let n = self.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        Ok(out)
    }

    /// Encrypt and send all of `data`.
    pub fn write_all(&mut self, mut data: &[u8]) -> Result<(), Error> {
        while !data.is_empty() {
            let chunk = &data[..data.len().min(16384)];
            loop {
                let UnbufferedStatus { discard, state } = self.conn.process_tls_records(&mut self.incoming[..self.in_len]);
                let mut sent = false;
                let next = match state.map_err(Error::Tls)? {
                    ConnectionState::WriteTraffic(mut w) => {
                        let n = encrypt_into(&mut self.outgoing, |out| w.encrypt(chunk, out))?;
                        send_all(&mut self.io, &self.outgoing[..n])?;
                        sent = true;
                        Next::Ready
                    }
                    other => handle(other, &mut self.io, &mut self.outgoing, &mut self.out_len, &mut self.plain)?,
                };
                discard_front(&mut self.incoming, &mut self.in_len, discard);
                if sent {
                    break;
                }
                match next {
                    Next::Again | Next::Ready => {}
                    Next::NeedData => self.fill(true)?,
                    Next::PeerClosed => return Err(Error::Closed),
                }
            }
            data = &data[chunk.len()..];
        }
        Ok(())
    }

    /// Send close_notify (best effort). The transport is closed when the stream is dropped.
    pub fn close(&mut self) {
        let UnbufferedStatus { discard, state } = self.conn.process_tls_records(&mut self.incoming[..self.in_len]);
        if let Ok(ConnectionState::WriteTraffic(mut w)) = state {
            if let Ok(n) = w.queue_close_notify(&mut self.outgoing) {
                let _ = send_all(&mut self.io, &self.outgoing[..n]);
            }
        }
        discard_front(&mut self.incoming, &mut self.in_len, discard);
    }

    /// Advance the state machine by one state.
    fn step(&mut self) -> Result<Next, Error> {
        let UnbufferedStatus { discard, state } = self.conn.process_tls_records(&mut self.incoming[..self.in_len]);
        let next = match state {
            Ok(st) => handle(st, &mut self.io, &mut self.outgoing, &mut self.out_len, &mut self.plain),
            Err(e) => Err(Error::Tls(e)),
        };
        discard_front(&mut self.incoming, &mut self.in_len, discard);
        next
    }

    /// Receive more ciphertext. During the handshake end-of-file is an error; afterwards it
    /// ends the stream (servers often close without close_notify).
    fn fill(&mut self, handshake: bool) -> Result<(), Error> {
        if self.in_len == self.incoming.len() {
            if self.incoming.len() >= INCOMING_MAX {
                return Err(Error::Tls(rustls::Error::General("TLS message too large".into())));
            }
            let n = (self.incoming.len() * 2).min(INCOMING_MAX);
            self.incoming.resize(n, 0);
        }
        let n = self.io.recv(&mut self.incoming[self.in_len..]).map_err(Error::Io)?;
        if n == 0 {
            if handshake {
                return Err(Error::Closed);
            }
            self.eof = true;
        }
        self.in_len += n;
        Ok(())
    }
}

/// Handle every state except `WriteTraffic`, which only `write_all` acts on.
fn handle<T: Transport>(
    state: ConnectionState<'_, '_, rustls::client::ClientConnectionData>,
    io: &mut T,
    outgoing: &mut Vec<u8>,
    out_len: &mut usize,
    plain: &mut Vec<u8>,
) -> Result<Next, Error> {
    Ok(match state {
        ConnectionState::EncodeTlsData(mut e) => {
            loop {
                match e.encode(&mut outgoing[*out_len..]) {
                    Ok(n) => {
                        *out_len += n;
                        break;
                    }
                    Err(EncodeError::InsufficientSize(s)) => {
                        let need = *out_len + s.required_size;
                        outgoing.resize(need.max(outgoing.len() * 2), 0);
                    }
                    Err(EncodeError::AlreadyEncoded) => break,
                }
            }
            Next::Again
        }
        ConnectionState::TransmitTlsData(t) => {
            send_all(io, &outgoing[..*out_len])?;
            *out_len = 0;
            t.done();
            Next::Again
        }
        ConnectionState::ReadTraffic(mut r) => {
            while let Some(rec) = r.next_record() {
                plain.extend_from_slice(rec.map_err(Error::Tls)?.payload);
            }
            Next::Again
        }
        ConnectionState::BlockedHandshake => Next::NeedData,
        ConnectionState::WriteTraffic(_) => Next::Ready,
        ConnectionState::PeerClosed | ConnectionState::Closed => Next::PeerClosed,
        _ => Next::NeedData,
    })
}

/// Run `f` (which encrypts into the buffer), growing the buffer if it is too small.
fn encrypt_into(out: &mut Vec<u8>, mut f: impl FnMut(&mut [u8]) -> Result<usize, EncryptError>) -> Result<usize, Error> {
    loop {
        match f(out) {
            Ok(n) => return Ok(n),
            Err(EncryptError::InsufficientSize(s)) => out.resize(s.required_size.max(out.len() * 2), 0),
            // The sequence space is exhausted (2^64 records): the connection cannot continue.
            Err(_) => return Err(Error::Tls(rustls::Error::EncryptError)),
        }
    }
}

fn send_all<T: Transport>(io: &mut T, mut data: &[u8]) -> Result<(), Error> {
    while !data.is_empty() {
        let n = io.send(data).map_err(Error::Io)?;
        if n == 0 {
            return Err(Error::Closed);
        }
        data = &data[n.min(data.len())..];
    }
    Ok(())
}

fn discard_front(buf: &mut [u8], len: &mut usize, n: usize) {
    let n = n.min(*len);
    if n > 0 {
        buf.copy_within(n..*len, 0);
        *len -= n;
    }
}
