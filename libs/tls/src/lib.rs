//! TLS 1.2 / 1.3 client for Ochre applications.
//!
//! [rustls](https://github.com/rustls/rustls) does the protocol; [`provider`] supplies the
//! cryptography from pure-Rust RustCrypto crates, so this builds for every app target
//! (`x86_64-unknown-linux-musl` core and `aarch64-unknown-none`) without C code or an OS.
//!
//! Certificates are always verified: the chain must lead to a trusted root (Mozilla's set from
//! `webpki-roots`, plus any certificates the user adds, see [`Trust::add_pem`]), the leaf must
//! be valid for the host name (or IP address) and the current time must lie inside every
//! certificate's validity period. There is no switch to turn this off.
//!
//! The crate is OS-independent: the caller supplies a [`Platform`] (random bytes and the wall
//! clock) and a [`Transport`] (a connected byte stream). `rt::net` wires these to the Ochre
//! kernel.
//!
//! ```ignore
//! let config = tls::client_config(&platform, tls::Trust::mozilla())?;
//! let mut s = tls::TlsStream::connect(config, "example.com", tcp)?;
//! s.write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n")?;
//! let n = s.read(&mut buf)?;
//! ```
#![no_std]

extern crate alloc;

pub mod provider;
mod stream;

use alloc::string::String;
use alloc::sync::Arc;
use core::fmt;

pub use rustls;
pub use stream::{SessionInfo, TlsStream, Transport};

use pki_types::pem::PemObject;
use pki_types::{CertificateDer, UnixTime};
use rustls::client::WebPkiServerVerifier;
use rustls::{CertificateError, ClientConfig, RootCertStore};

/// What the TLS client needs from the operating system.
#[derive(Clone, Copy)]
pub struct Platform {
    /// Fill the buffer with cryptographically secure random bytes.
    pub random: provider::RandomFn,
    /// Seconds since the Unix epoch (UTC), or `None` if the clock is not set.
    pub unix_time: fn() -> Option<u64>,
}

#[derive(Debug)]
struct Clock(fn() -> Option<u64>);

impl rustls::time_provider::TimeProvider for Clock {
    fn current_time(&self) -> Option<UnixTime> {
        (self.0)().map(|s| UnixTime::since_unix_epoch(core::time::Duration::from_secs(s)))
    }
}

/// The set of trusted root certificates.
pub struct Trust {
    store: RootCertStore,
}

impl Trust {
    /// Mozilla's root store (as shipped by the `webpki-roots` crate).
    pub fn mozilla() -> Trust {
        Trust { store: RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() } }
    }

    /// An empty store (for tests).
    pub fn empty() -> Trust {
        Trust { store: RootCertStore::empty() }
    }

    /// Add every `-----BEGIN CERTIFICATE-----` block of a PEM file as a trusted root.
    /// Returns how many were added; malformed blocks are skipped.
    pub fn add_pem(&mut self, pem: &[u8]) -> usize {
        let mut n = 0;
        for der in CertificateDer::pem_slice_iter(pem).flatten() {
            if self.add_der(der.as_ref()) {
                n += 1;
            }
        }
        n
    }

    /// Add one DER-encoded certificate as a trusted root; false if it does not parse.
    pub fn add_der(&mut self, der: &[u8]) -> bool {
        self.store.add(CertificateDer::from(der.to_vec())).is_ok()
    }

    /// Number of trusted roots.
    pub fn len(&self) -> usize {
        self.store.len()
    }

    pub fn is_empty(&self) -> bool {
        self.store.is_empty()
    }
}

/// Build a client configuration (TLS 1.3 and 1.2, certificate verification against `trust`).
/// Build it once and share it: it holds the crypto provider and the parsed roots.
pub fn client_config(platform: &Platform, trust: Trust) -> Result<Arc<ClientConfig>, Error> {
    client_config_versions(platform, trust, &[&rustls::version::TLS13, &rustls::version::TLS12])
}

/// Like [`client_config`] with an explicit list of protocol versions.
pub fn client_config_versions(
    platform: &Platform,
    trust: Trust,
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> Result<Arc<ClientConfig>, Error> {
    let provider = Arc::new(provider::provider(platform.random));
    let clock = Arc::new(Clock(platform.unix_time));
    let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(trust.store), provider.clone())
        .build()
        .map_err(|e| Error::Config(alloc::format!("{e}")))?;
    let mut config = ClientConfig::builder_with_details(provider, clock)
        .with_protocol_versions(versions)
        .map_err(Error::Tls)?
        .with_webpki_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = alloc::vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// Broad classes of failure, for choosing what to show the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The certificate chain does not lead to a trusted root (includes self-signed).
    CertUntrusted,
    /// A certificate in the chain has expired.
    CertExpired,
    /// A certificate in the chain is not valid yet (or the clock is wrong).
    CertNotYetValid,
    /// The certificate is not valid for the requested host name.
    CertNameMismatch,
    /// Any other certificate problem (bad signature, unsupported algorithm, wrong usage...).
    CertInvalid,
    /// The system clock is not set, so certificates cannot be checked.
    NoClock,
    /// The server does not support any protocol version / cipher / group we offer.
    Incompatible,
    /// The server sent an alert or broke the protocol.
    Protocol,
    /// The underlying connection failed or was closed early.
    Io,
    /// The host name is not a valid DNS name or IP address.
    BadName,
    /// Configuration error.
    Config,
}

impl ErrorKind {
    /// True for the certificate problems a browser shows a security warning for.
    pub fn is_certificate(self) -> bool {
        matches!(
            self,
            ErrorKind::CertUntrusted
                | ErrorKind::CertExpired
                | ErrorKind::CertNotYetValid
                | ErrorKind::CertNameMismatch
                | ErrorKind::CertInvalid
                | ErrorKind::NoClock
        )
    }
}

/// A TLS connection error.
#[derive(Debug)]
pub enum Error {
    /// The transport returned this (negative errno-style) code.
    Io(isize),
    /// The peer closed the connection during the handshake.
    Closed,
    /// rustls reported an error.
    Tls(rustls::Error),
    /// The host name is not a valid server name.
    BadName,
    /// The configuration could not be built.
    Config(String),
}

impl Error {
    pub fn kind(&self) -> ErrorKind {
        use rustls::Error as E;
        match self {
            Error::Io(_) | Error::Closed => ErrorKind::Io,
            Error::BadName => ErrorKind::BadName,
            Error::Config(_) => ErrorKind::Config,
            Error::Tls(E::InvalidCertificate(c)) => match c {
                // Without std, webpki's structural chain errors (a CA certificate used as the
                // server certificate, which is what most self-signed certificates are, path
                // length or name constraints...) arrive as an opaque `Other`.
                CertificateError::UnknownIssuer | CertificateError::Other(_) => ErrorKind::CertUntrusted,
                CertificateError::Expired | CertificateError::ExpiredContext { .. } => ErrorKind::CertExpired,
                CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => ErrorKind::CertNotYetValid,
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
                    ErrorKind::CertNameMismatch
                }
                _ => ErrorKind::CertInvalid,
            },
            Error::Tls(E::FailedToGetCurrentTime) => ErrorKind::NoClock,
            Error::Tls(E::PeerIncompatible(_)) | Error::Tls(E::NoCertificatesPresented) => ErrorKind::Incompatible,
            Error::Tls(E::AlertReceived(
                rustls::AlertDescription::HandshakeFailure | rustls::AlertDescription::ProtocolVersion | rustls::AlertDescription::InsufficientSecurity,
            )) => {
                ErrorKind::Incompatible
            }
            Error::Tls(_) => ErrorKind::Protocol,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use rustls::Error as E;
        match self {
            Error::Io(code) => write!(f, "connection error ({code})"),
            Error::Closed => f.write_str("the server closed the connection during the TLS handshake"),
            Error::BadName => f.write_str("invalid host name"),
            Error::Config(s) => write!(f, "TLS configuration error: {s}"),
            Error::Tls(E::InvalidCertificate(c)) => match c {
                CertificateError::UnknownIssuer => f.write_str("certificate not trusted (unknown issuer or self-signed)"),
                CertificateError::Expired | CertificateError::ExpiredContext { .. } => f.write_str("certificate expired"),
                CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
                    f.write_str("certificate not valid yet (check the system clock)")
                }
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
                    f.write_str("certificate name mismatch (issued for a different host)")
                }
                CertificateError::Other(_) => {
                    f.write_str("certificate not trusted (invalid chain or self-signed certificate)")
                }
                other => write!(f, "invalid certificate: {other:?}"),
            },
            Error::Tls(E::FailedToGetCurrentTime) => f.write_str("system clock not set; cannot check certificates"),
            Error::Tls(e) => write!(f, "TLS error: {e}"),
        }
    }
}
