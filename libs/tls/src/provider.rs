//! A rustls `CryptoProvider` built from pure-Rust RustCrypto primitives.
//!
//! Only what a TLS client needs is implemented:
//!
//! - cipher suites: TLS 1.3 AES-128/256-GCM and ChaCha20-Poly1305; TLS 1.2 ECDHE-ECDSA and
//!   ECDHE-RSA with the same three AEADs,
//! - key exchange: X25519, P-256, P-384,
//! - signature verification (handshake and certificate chain): ECDSA P-256 / P-384,
//!   Ed25519, RSA PKCS#1 v1.5 and RSA-PSS with SHA-256/384/512 (RSA keys of 2048..8192 bits).
//!
//! Randomness comes from a function supplied by the platform (on Ochre `rt::random_fill`,
//! the kernel CSPRNG), so nothing here depends on an operating system.
//!
//! The structure follows the RustCrypto `rustls-rustcrypto` provider (MIT / Apache-2.0).

use alloc::boxed::Box;
use core::convert::Infallible;
use core::marker::PhantomData;

use aead::{AeadInOut, KeyInit};
use pki_types::{AlgorithmIdentifier, InvalidSignature, SignatureVerificationAlgorithm, alg_id};
use rustls::crypto::cipher::{
    self, AeadKey, InboundOpaqueMessage, InboundPlainMessage, Iv, KeyBlockShape, MessageDecrypter, MessageEncrypter,
    OutboundOpaqueMessage, OutboundPlainMessage, PrefixedPayload, Tls12AeadAlgorithm, Tls13AeadAlgorithm,
    UnsupportedOperationError,
};
use rustls::crypto::{
    self, ActiveKeyExchange, CipherSuiteCommon, CryptoProvider, GetRandomFailed, KeyExchangeAlgorithm, KeyProvider,
    SecureRandom, SharedSecret, SupportedKxGroup, WebPkiSupportedAlgorithms,
};
use rustls::{
    CipherSuite, ConnectionTrafficSecrets, ContentType, NamedGroup, PeerMisbehaved, ProtocolVersion, SignatureScheme,
    SupportedCipherSuite, Tls12CipherSuite, Tls13CipherSuite,
};

/// Source of cryptographically secure random bytes.
pub type RandomFn = fn(&mut [u8]);

/// Build the provider. `random` must fill its argument with secure random bytes.
///
/// A handful of small objects (the random source and the key-exchange groups, which rustls
/// wants as `&'static`) are leaked, so build the provider once per process.
pub fn provider(random: RandomFn) -> CryptoProvider {
    let rng: &'static Random = Box::leak(Box::new(Random(random)));
    let groups: &'static [&'static dyn SupportedKxGroup] = Box::leak(Box::new([
        &*Box::leak(Box::new(X25519(*rng))) as &dyn SupportedKxGroup,
        &*Box::leak(Box::new(Ecdh::<p256::NistP256>::new(NamedGroup::secp256r1, *rng))),
        &*Box::leak(Box::new(Ecdh::<p384::NistP384>::new(NamedGroup::secp384r1, *rng))),
    ]));
    CryptoProvider {
        cipher_suites: CIPHER_SUITES.to_vec(),
        kx_groups: groups.to_vec(),
        signature_verification_algorithms: ALGORITHMS,
        secure_random: rng,
        key_provider: &NoKeys,
    }
}

// ---------------------------------------------------------------------------------------------
// Randomness

/// The platform random source, usable both by rustls and as a RustCrypto RNG.
#[derive(Clone, Copy)]
pub struct Random(pub RandomFn);

impl core::fmt::Debug for Random {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Random")
    }
}

impl SecureRandom for Random {
    fn fill(&self, buf: &mut [u8]) -> Result<(), GetRandomFailed> {
        (self.0)(buf);
        Ok(())
    }
}

impl rand_core::TryRng for Random {
    type Error = Infallible;
    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        let mut b = [0u8; 4];
        (self.0)(&mut b);
        Ok(u32::from_le_bytes(b))
    }
    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        let mut b = [0u8; 8];
        (self.0)(&mut b);
        Ok(u64::from_le_bytes(b))
    }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Infallible> {
        (self.0)(dst);
        Ok(())
    }
}

impl rand_core::TryCryptoRng for Random {}

/// Client certificates are not supported, so there are no private keys to load.
#[derive(Debug)]
struct NoKeys;

impl KeyProvider for NoKeys {
    fn load_private_key(
        &self,
        _key: pki_types::PrivateKeyDer<'static>,
    ) -> Result<alloc::sync::Arc<dyn rustls::sign::SigningKey>, rustls::Error> {
        Err(rustls::Error::General("private keys are not supported".into()))
    }
}

// ---------------------------------------------------------------------------------------------
// Hashes and HMAC

macro_rules! hash_impl {
    ($name:ident, $ctx:ident, $digest:ty, $alg:expr) => {
        struct $name;

        impl crypto::hash::Hash for $name {
            fn start(&self) -> Box<dyn crypto::hash::Context> {
                Box::new($ctx(<$digest as sha2::Digest>::new()))
            }
            fn hash(&self, data: &[u8]) -> crypto::hash::Output {
                crypto::hash::Output::new(&<$digest as sha2::Digest>::digest(data))
            }
            fn output_len(&self) -> usize {
                <$digest as sha2::Digest>::output_size()
            }
            fn algorithm(&self) -> crypto::hash::HashAlgorithm {
                $alg
            }
        }

        struct $ctx($digest);

        impl crypto::hash::Context for $ctx {
            fn fork_finish(&self) -> crypto::hash::Output {
                crypto::hash::Output::new(&sha2::Digest::finalize(self.0.clone()))
            }
            fn fork(&self) -> Box<dyn crypto::hash::Context> {
                Box::new($ctx(self.0.clone()))
            }
            fn finish(self: Box<Self>) -> crypto::hash::Output {
                crypto::hash::Output::new(&sha2::Digest::finalize(self.0))
            }
            fn update(&mut self, data: &[u8]) {
                sha2::Digest::update(&mut self.0, data);
            }
        }
    };
}

hash_impl!(Sha256Hash, Sha256Ctx, sha2::Sha256, crypto::hash::HashAlgorithm::SHA256);
hash_impl!(Sha384Hash, Sha384Ctx, sha2::Sha384, crypto::hash::HashAlgorithm::SHA384);

macro_rules! hmac_impl {
    ($name:ident, $key:ident, $digest:ty) => {
        struct $name;

        impl crypto::hmac::Hmac for $name {
            fn with_key(&self, key: &[u8]) -> Box<dyn crypto::hmac::Key> {
                // HMAC takes keys of any length (long keys are hashed), so this cannot fail.
                let mac = <hmac::Hmac<$digest> as hmac::KeyInit>::new_from_slice(key).expect("HMAC accepts any key length");
                Box::new($key(mac))
            }
            fn hash_output_len(&self) -> usize {
                <$digest as sha2::Digest>::output_size()
            }
        }

        struct $key(hmac::Hmac<$digest>);

        impl crypto::hmac::Key for $key {
            fn sign_concat(&self, first: &[u8], middle: &[&[u8]], last: &[u8]) -> crypto::hmac::Tag {
                use hmac::Mac;
                let mut m = self.0.clone();
                m.update(first);
                for part in middle {
                    m.update(part);
                }
                m.update(last);
                crypto::hmac::Tag::new(&m.finalize().into_bytes())
            }
            fn tag_len(&self) -> usize {
                <$digest as sha2::Digest>::output_size()
            }
        }
    };
}

hmac_impl!(HmacSha256, HmacSha256Key, sha2::Sha256);
hmac_impl!(HmacSha384, HmacSha384Key, sha2::Sha384);

// ---------------------------------------------------------------------------------------------
// AEAD record protection

const TAG_LEN: usize = 16;
/// TLS 1.2 AES-GCM sends the low 8 bytes of the nonce in every record.
const GCM_EXPLICIT_NONCE_LEN: usize = 8;

/// How records are framed for a given protocol version and cipher.
#[derive(Clone, Copy, PartialEq)]
enum Framing {
    /// TLS 1.3: nonce = iv ^ seq, inner content type appended, AAD = record header.
    Tls13,
    /// TLS 1.2 ChaCha20-Poly1305 (RFC 7905): nonce = iv ^ seq, AAD = seq + header.
    Tls12Implicit,
    /// TLS 1.2 AES-GCM (RFC 5288): 4-byte fixed IV + 8-byte explicit nonce in the record.
    Tls12Explicit,
}

/// An AEAD algorithm `A` (12-byte nonce, 16-byte tag) as a rustls TLS 1.2 / 1.3 algorithm.
struct Aead<A> {
    key_len: usize,
    _a: PhantomData<fn() -> A>,
}

impl<A> Aead<A> {
    const fn new(key_len: usize) -> Self {
        Aead { key_len, _a: PhantomData }
    }
}

/// One direction of a connection: the keyed cipher and its IV.
struct Record<A> {
    cipher: A,
    iv: Iv,
    framing: Framing,
}

impl<A: AeadInOut + KeyInit + Send + Sync + 'static> Aead<A> {
    fn record(&self, key: &AeadKey, iv: Iv, framing: Framing) -> Record<A> {
        // rustls derives exactly `key_len` bytes, which is what the cipher expects.
        let cipher = A::new_from_slice(key.as_ref()).expect("rustls supplies keys of the advertised length");
        Record { cipher, iv, framing }
    }
}

impl<A: AeadInOut + KeyInit + Send + Sync + 'static> Tls13AeadAlgorithm for Aead<A> {
    fn encrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageEncrypter> {
        Box::new(self.record(&key, iv, Framing::Tls13))
    }
    fn decrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageDecrypter> {
        Box::new(self.record(&key, iv, Framing::Tls13))
    }
    fn key_len(&self) -> usize {
        self.key_len
    }
    fn extract_keys(&self, _key: AeadKey, _iv: Iv) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> {
        Err(UnsupportedOperationError)
    }
}

/// TLS 1.2 framing is selected by the key length: AES-GCM (16 / 32-byte keys) uses an explicit
/// nonce, ChaCha20-Poly1305 does not.
struct Tls12<A>(Aead<A>, Framing);

impl<A: AeadInOut + KeyInit + Send + Sync + 'static> Tls12AeadAlgorithm for Tls12<A> {
    fn encrypter(&self, key: AeadKey, iv: &[u8], extra: &[u8]) -> Box<dyn MessageEncrypter> {
        let mut n = [0u8; 12];
        match self.1 {
            Framing::Tls12Explicit => {
                n[..4].copy_from_slice(&iv[..4]);
                n[4..].copy_from_slice(&extra[..GCM_EXPLICIT_NONCE_LEN]);
            }
            _ => n.copy_from_slice(&iv[..12]),
        }
        Box::new(self.0.record(&key, Iv::new(n), self.1))
    }
    fn decrypter(&self, key: AeadKey, iv: &[u8]) -> Box<dyn MessageDecrypter> {
        let mut n = [0u8; 12];
        let fixed = if self.1 == Framing::Tls12Explicit { 4 } else { 12 };
        n[..fixed].copy_from_slice(&iv[..fixed]);
        Box::new(self.0.record(&key, Iv::new(n), self.1))
    }
    fn key_block_shape(&self) -> KeyBlockShape {
        match self.1 {
            Framing::Tls12Explicit => {
                KeyBlockShape { enc_key_len: self.0.key_len, fixed_iv_len: 4, explicit_nonce_len: GCM_EXPLICIT_NONCE_LEN }
            }
            _ => KeyBlockShape { enc_key_len: self.0.key_len, fixed_iv_len: 12, explicit_nonce_len: 0 },
        }
    }
    fn extract_keys(
        &self,
        _key: AeadKey,
        _iv: &[u8],
        _explicit: &[u8],
    ) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> {
        Err(UnsupportedOperationError)
    }
}

impl<A: AeadInOut> Record<A> {
    fn seal(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> Result<[u8; TAG_LEN], rustls::Error> {
        let nonce = aead::Nonce::<A>::try_from(&nonce[..]).map_err(|_| rustls::Error::EncryptError)?;
        let tag = self.cipher.encrypt_inout_detached(&nonce, aad, data.into()).map_err(|_| rustls::Error::EncryptError)?;
        tag.as_slice().try_into().map_err(|_| rustls::Error::EncryptError)
    }

    fn open(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8], tag: &[u8]) -> Result<(), rustls::Error> {
        let nonce = aead::Nonce::<A>::try_from(&nonce[..]).map_err(|_| rustls::Error::DecryptError)?;
        let tag = aead::Tag::<A>::try_from(tag).map_err(|_| rustls::Error::DecryptError)?;
        self.cipher.decrypt_inout_detached(&nonce, aad, data.into(), &tag).map_err(|_| rustls::Error::DecryptError)
    }
}

impl<A: AeadInOut + Send + Sync> MessageEncrypter for Record<A> {
    fn encrypt(&mut self, m: OutboundPlainMessage<'_>, seq: u64) -> Result<OutboundOpaqueMessage, rustls::Error> {
        let total = self.encrypted_payload_len(m.payload.len());
        let nonce = cipher::Nonce::new(&self.iv, seq).0;
        let mut payload = PrefixedPayload::with_capacity(total);
        match self.framing {
            Framing::Tls13 => {
                payload.extend_from_chunks(&m.payload);
                payload.extend_from_slice(&m.typ.to_array());
                let aad = cipher::make_tls13_aad(total);
                let tag = self.seal(&nonce, &aad, payload.as_mut())?;
                payload.extend_from_slice(&tag);
                Ok(OutboundOpaqueMessage::new(ContentType::ApplicationData, ProtocolVersion::TLSv1_2, payload))
            }
            Framing::Tls12Implicit => {
                payload.extend_from_chunks(&m.payload);
                let aad = cipher::make_tls12_aad(seq, m.typ, m.version, m.payload.len());
                let tag = self.seal(&nonce, &aad, payload.as_mut())?;
                payload.extend_from_slice(&tag);
                Ok(OutboundOpaqueMessage::new(m.typ, m.version, payload))
            }
            Framing::Tls12Explicit => {
                payload.extend_from_slice(&nonce[4..]);
                payload.extend_from_chunks(&m.payload);
                let aad = cipher::make_tls12_aad(seq, m.typ, m.version, m.payload.len());
                let tag = self.seal(&nonce, &aad, &mut payload.as_mut()[GCM_EXPLICIT_NONCE_LEN..])?;
                payload.extend_from_slice(&tag);
                Ok(OutboundOpaqueMessage::new(m.typ, m.version, payload))
            }
        }
    }

    fn encrypted_payload_len(&self, len: usize) -> usize {
        match self.framing {
            Framing::Tls13 => len + 1 + TAG_LEN,
            Framing::Tls12Implicit => len + TAG_LEN,
            Framing::Tls12Explicit => len + GCM_EXPLICIT_NONCE_LEN + TAG_LEN,
        }
    }
}

impl<A: AeadInOut + Send + Sync> MessageDecrypter for Record<A> {
    fn decrypt<'a>(&mut self, mut m: InboundOpaqueMessage<'a>, seq: u64) -> Result<InboundPlainMessage<'a>, rustls::Error> {
        let len = m.payload.len();
        match self.framing {
            Framing::Tls13 => {
                let body = len.checked_sub(TAG_LEN).ok_or(rustls::Error::DecryptError)?;
                let nonce = cipher::Nonce::new(&self.iv, seq).0;
                let aad = cipher::make_tls13_aad(len);
                let (data, tag) = m.payload.split_at_mut(body);
                self.open(&nonce, &aad, data, tag)?;
                m.payload.truncate(body);
                m.into_tls13_unpadded_message()
            }
            Framing::Tls12Implicit => {
                let body = len.checked_sub(TAG_LEN).ok_or(rustls::Error::DecryptError)?;
                let nonce = cipher::Nonce::new(&self.iv, seq).0;
                let aad = cipher::make_tls12_aad(seq, m.typ, m.version, body);
                let (data, tag) = m.payload.split_at_mut(body);
                self.open(&nonce, &aad, data, tag)?;
                m.payload.truncate(body);
                Ok(m.into_plain_message())
            }
            Framing::Tls12Explicit => {
                let body = len.checked_sub(GCM_EXPLICIT_NONCE_LEN + TAG_LEN).ok_or(rustls::Error::DecryptError)?;
                let mut nonce = [0u8; 12];
                nonce[..4].copy_from_slice(&self.iv.as_ref()[..4]);
                nonce[4..].copy_from_slice(&m.payload[..GCM_EXPLICIT_NONCE_LEN]);
                let aad = cipher::make_tls12_aad(seq, m.typ, m.version, body);
                let (data, tag) = m.payload[GCM_EXPLICIT_NONCE_LEN..].split_at_mut(body);
                self.open(&nonce, &aad, data, tag)?;
                m.payload.copy_within(GCM_EXPLICIT_NONCE_LEN..GCM_EXPLICIT_NONCE_LEN + body, 0);
                m.payload.truncate(body);
                Ok(m.into_plain_message())
            }
        }
    }
}

type Aes128Gcm = aes_gcm::Aes128Gcm;
type Aes256Gcm = aes_gcm::Aes256Gcm;
type ChaCha = chacha20poly1305::ChaCha20Poly1305;

static AES128_GCM: Aead<Aes128Gcm> = Aead::new(16);
static AES256_GCM: Aead<Aes256Gcm> = Aead::new(32);
static CHACHA20_POLY1305: Aead<ChaCha> = Aead::new(32);
static TLS12_AES128_GCM: Tls12<Aes128Gcm> = Tls12(Aead::new(16), Framing::Tls12Explicit);
static TLS12_AES256_GCM: Tls12<Aes256Gcm> = Tls12(Aead::new(32), Framing::Tls12Explicit);
static TLS12_CHACHA20_POLY1305: Tls12<ChaCha> = Tls12(Aead::new(32), Framing::Tls12Implicit);

// ---------------------------------------------------------------------------------------------
// Cipher suites

/// AES-GCM keys must be changed after 2^24 full-size records (rustls then sends a key update).
const GCM_LIMIT: u64 = 1 << 24;

static TLS13_AES_128_GCM_SHA256: Tls13CipherSuite = Tls13CipherSuite {
    common: CipherSuiteCommon {
        suite: CipherSuite::TLS13_AES_128_GCM_SHA256,
        hash_provider: &Sha256Hash,
        confidentiality_limit: GCM_LIMIT,
    },
    hkdf_provider: &crypto::tls13::HkdfUsingHmac(&HmacSha256),
    aead_alg: &AES128_GCM,
    quic: None,
};

static TLS13_AES_256_GCM_SHA384: Tls13CipherSuite = Tls13CipherSuite {
    common: CipherSuiteCommon {
        suite: CipherSuite::TLS13_AES_256_GCM_SHA384,
        hash_provider: &Sha384Hash,
        confidentiality_limit: GCM_LIMIT,
    },
    hkdf_provider: &crypto::tls13::HkdfUsingHmac(&HmacSha384),
    aead_alg: &AES256_GCM,
    quic: None,
};

static TLS13_CHACHA20_POLY1305_SHA256: Tls13CipherSuite = Tls13CipherSuite {
    common: CipherSuiteCommon {
        suite: CipherSuite::TLS13_CHACHA20_POLY1305_SHA256,
        hash_provider: &Sha256Hash,
        confidentiality_limit: u64::MAX,
    },
    hkdf_provider: &crypto::tls13::HkdfUsingHmac(&HmacSha256),
    aead_alg: &CHACHA20_POLY1305,
    quic: None,
};

static TLS12_ECDSA_SCHEMES: [SignatureScheme; 3] =
    [SignatureScheme::ECDSA_NISTP256_SHA256, SignatureScheme::ECDSA_NISTP384_SHA384, SignatureScheme::ED25519];

static TLS12_RSA_SCHEMES: [SignatureScheme; 6] = [
    SignatureScheme::RSA_PSS_SHA256,
    SignatureScheme::RSA_PSS_SHA384,
    SignatureScheme::RSA_PSS_SHA512,
    SignatureScheme::RSA_PKCS1_SHA256,
    SignatureScheme::RSA_PKCS1_SHA384,
    SignatureScheme::RSA_PKCS1_SHA512,
];

macro_rules! tls12_suite {
    ($name:ident, $suite:ident, $hash:expr, $hmac:expr, $sign:expr, $aead:expr, $limit:expr) => {
        static $name: Tls12CipherSuite = Tls12CipherSuite {
            common: CipherSuiteCommon { suite: CipherSuite::$suite, hash_provider: $hash, confidentiality_limit: $limit },
            prf_provider: &crypto::tls12::PrfUsingHmac($hmac),
            kx: KeyExchangeAlgorithm::ECDHE,
            sign: $sign,
            aead_alg: $aead,
        };
    };
}

tls12_suite!(ECDSA_AES128, TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256, &Sha256Hash, &HmacSha256, &TLS12_ECDSA_SCHEMES, &TLS12_AES128_GCM, GCM_LIMIT);
tls12_suite!(ECDSA_AES256, TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384, &Sha384Hash, &HmacSha384, &TLS12_ECDSA_SCHEMES, &TLS12_AES256_GCM, GCM_LIMIT);
tls12_suite!(ECDSA_CHACHA, TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256, &Sha256Hash, &HmacSha256, &TLS12_ECDSA_SCHEMES, &TLS12_CHACHA20_POLY1305, u64::MAX);
tls12_suite!(RSA_AES128, TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256, &Sha256Hash, &HmacSha256, &TLS12_RSA_SCHEMES, &TLS12_AES128_GCM, GCM_LIMIT);
tls12_suite!(RSA_AES256, TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384, &Sha384Hash, &HmacSha384, &TLS12_RSA_SCHEMES, &TLS12_AES256_GCM, GCM_LIMIT);
tls12_suite!(RSA_CHACHA, TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256, &Sha256Hash, &HmacSha256, &TLS12_RSA_SCHEMES, &TLS12_CHACHA20_POLY1305, u64::MAX);

/// All suites in order of preference (TLS 1.3 first; AES before ChaCha as the servers we
/// talk to usually have AES hardware, and our software AES is constant-time).
static CIPHER_SUITES: [SupportedCipherSuite; 9] = [
    SupportedCipherSuite::Tls13(&TLS13_AES_128_GCM_SHA256),
    SupportedCipherSuite::Tls13(&TLS13_AES_256_GCM_SHA384),
    SupportedCipherSuite::Tls13(&TLS13_CHACHA20_POLY1305_SHA256),
    SupportedCipherSuite::Tls12(&ECDSA_AES128),
    SupportedCipherSuite::Tls12(&ECDSA_AES256),
    SupportedCipherSuite::Tls12(&ECDSA_CHACHA),
    SupportedCipherSuite::Tls12(&RSA_AES128),
    SupportedCipherSuite::Tls12(&RSA_AES256),
    SupportedCipherSuite::Tls12(&RSA_CHACHA),
];

// ---------------------------------------------------------------------------------------------
// Key exchange

#[derive(Debug)]
struct X25519(Random);

impl SupportedKxGroup for X25519 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, rustls::Error> {
        let mut rng = self.0;
        let secret = x25519_dalek::EphemeralSecret::random_from_rng(&mut rng);
        let public = x25519_dalek::PublicKey::from(&secret);
        Ok(Box::new(X25519Exchange { secret, public }))
    }
    fn name(&self) -> NamedGroup {
        NamedGroup::X25519
    }
}

struct X25519Exchange {
    secret: x25519_dalek::EphemeralSecret,
    public: x25519_dalek::PublicKey,
}

impl ActiveKeyExchange for X25519Exchange {
    fn complete(self: Box<Self>, peer: &[u8]) -> Result<SharedSecret, rustls::Error> {
        let peer: [u8; 32] = peer.try_into().map_err(|_| rustls::Error::from(PeerMisbehaved::InvalidKeyShare))?;
        let shared = self.secret.diffie_hellman(&x25519_dalek::PublicKey::from(peer));
        // An all-zero result means the peer sent a low-order point (RFC 8446 7.4.2).
        if !shared.was_contributory() {
            return Err(PeerMisbehaved::InvalidKeyShare.into());
        }
        Ok(SharedSecret::from(&shared.as_bytes()[..]))
    }
    fn pub_key(&self) -> &[u8] {
        self.public.as_bytes()
    }
    fn group(&self) -> NamedGroup {
        NamedGroup::X25519
    }
}

/// ECDHE over a NIST curve (P-256 or P-384), uncompressed points.
struct Ecdh<C> {
    name: NamedGroup,
    rng: Random,
    _c: PhantomData<fn() -> C>,
}

impl<C> Ecdh<C> {
    fn new(name: NamedGroup, rng: Random) -> Self {
        Ecdh { name, rng, _c: PhantomData }
    }
}

impl<C> core::fmt::Debug for Ecdh<C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Ecdh({:?})", self.name)
    }
}

type FieldPoint<C> = elliptic_curve::sec1::Sec1Point<C>;

impl<C> SupportedKxGroup for Ecdh<C>
where
    C: elliptic_curve::CurveArithmetic + elliptic_curve::point::PointCompression + Send + Sync + 'static,
    elliptic_curve::AffinePoint<C>: elliptic_curve::sec1::FromSec1Point<C> + elliptic_curve::sec1::ToSec1Point<C>,
    elliptic_curve::FieldBytesSize<C>: elliptic_curve::sec1::ModulusSize,
{
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, rustls::Error> {
        let mut rng = self.rng;
        let secret = <elliptic_curve::ecdh::EphemeralSecret<C> as elliptic_curve::Generate>::generate_from_rng(&mut rng);
        let public: FieldPoint<C> = secret.public_key().into();
        Ok(Box::new(EcdhExchange { name: self.name, secret, public: Box::from(public.as_bytes()) }))
    }
    fn name(&self) -> NamedGroup {
        self.name
    }
}

struct EcdhExchange<C: elliptic_curve::CurveArithmetic> {
    name: NamedGroup,
    secret: elliptic_curve::ecdh::EphemeralSecret<C>,
    public: Box<[u8]>,
}

impl<C> ActiveKeyExchange for EcdhExchange<C>
where
    C: elliptic_curve::CurveArithmetic + Send + Sync + 'static,
    elliptic_curve::AffinePoint<C>: elliptic_curve::sec1::FromSec1Point<C> + elliptic_curve::sec1::ToSec1Point<C>,
    elliptic_curve::FieldBytesSize<C>: elliptic_curve::sec1::ModulusSize,
{
    fn complete(self: Box<Self>, peer: &[u8]) -> Result<SharedSecret, rustls::Error> {
        // TLS only allows the uncompressed form (RFC 8446 4.2.8.2).
        if peer.first() != Some(&4) {
            return Err(PeerMisbehaved::InvalidKeyShare.into());
        }
        let peer = elliptic_curve::PublicKey::<C>::from_sec1_bytes(peer)
            .map_err(|_| rustls::Error::from(PeerMisbehaved::InvalidKeyShare))?;
        let shared = self.secret.diffie_hellman(&peer);
        Ok(SharedSecret::from(&shared.raw_secret_bytes()[..]))
    }
    fn pub_key(&self) -> &[u8] {
        &self.public
    }
    fn group(&self) -> NamedGroup {
        self.name
    }
}

// ---------------------------------------------------------------------------------------------
// Signature verification

macro_rules! ecdsa_verifier {
    ($name:ident, $ty:ident, $key_alg:expr, $sig_alg:expr, $curve:ty, $digest:ty) => {
        #[derive(Debug)]
        struct $ty;

        impl SignatureVerificationAlgorithm for $ty {
            fn public_key_alg_id(&self) -> AlgorithmIdentifier {
                $key_alg
            }
            fn signature_alg_id(&self) -> AlgorithmIdentifier {
                $sig_alg
            }
            fn verify_signature(&self, public_key: &[u8], message: &[u8], signature: &[u8]) -> Result<(), InvalidSignature> {
                use signature::hazmat::PrehashVerifier;
                let sig = ecdsa::Signature::<$curve>::from_der(signature).map_err(|_| InvalidSignature)?;
                let key = ecdsa::VerifyingKey::<$curve>::from_sec1_bytes(public_key).map_err(|_| InvalidSignature)?;
                let digest = <$digest as sha2::Digest>::digest(message);
                key.verify_prehash(&digest, &sig).map_err(|_| InvalidSignature)
            }
        }

        static $name: &dyn SignatureVerificationAlgorithm = &$ty;
    };
}

ecdsa_verifier!(ECDSA_P256_SHA256, EcdsaP256Sha256, alg_id::ECDSA_P256, alg_id::ECDSA_SHA256, p256::NistP256, sha2::Sha256);
ecdsa_verifier!(ECDSA_P256_SHA384, EcdsaP256Sha384, alg_id::ECDSA_P256, alg_id::ECDSA_SHA384, p256::NistP256, sha2::Sha384);
ecdsa_verifier!(ECDSA_P384_SHA256, EcdsaP384Sha256, alg_id::ECDSA_P384, alg_id::ECDSA_SHA256, p384::NistP384, sha2::Sha256);
ecdsa_verifier!(ECDSA_P384_SHA384, EcdsaP384Sha384, alg_id::ECDSA_P384, alg_id::ECDSA_SHA384, p384::NistP384, sha2::Sha384);

#[derive(Debug)]
struct Ed25519;

impl SignatureVerificationAlgorithm for Ed25519 {
    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        alg_id::ED25519
    }
    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        alg_id::ED25519
    }
    fn verify_signature(&self, public_key: &[u8], message: &[u8], signature: &[u8]) -> Result<(), InvalidSignature> {
        let key: &[u8; 32] = public_key.try_into().map_err(|_| InvalidSignature)?;
        let sig = ed25519_dalek::Signature::from_slice(signature).map_err(|_| InvalidSignature)?;
        let key = ed25519_dalek::VerifyingKey::from_bytes(key).map_err(|_| InvalidSignature)?;
        key.verify_strict(message, &sig).map_err(|_| InvalidSignature)
    }
}

static ED25519: &dyn SignatureVerificationAlgorithm = &Ed25519;

/// RSA keys outside this range (in bits) are rejected, as browsers and webpki/ring do.
const RSA_BITS: core::ops::RangeInclusive<usize> = 2048..=8192;

fn rsa_key(der: &[u8]) -> Result<rsa::PublicKey, InvalidSignature> {
    use rsa::pkcs1::DecodeRsaPublicKey;
    use rsa::traits::PublicKeyParts;
    let key = rsa::PublicKey::from_pkcs1_der(der).map_err(|_| InvalidSignature)?;
    if !RSA_BITS.contains(&(key.n().bit_width() as usize)) {
        return Err(InvalidSignature);
    }
    Ok(key)
}

macro_rules! rsa_verifier {
    ($name:ident, $ty:ident, $sig_alg:expr, $scheme:ident, $digest:ty) => {
        #[derive(Debug)]
        struct $ty;

        impl SignatureVerificationAlgorithm for $ty {
            fn public_key_alg_id(&self) -> AlgorithmIdentifier {
                alg_id::RSA_ENCRYPTION
            }
            fn signature_alg_id(&self) -> AlgorithmIdentifier {
                $sig_alg
            }
            fn verify_signature(&self, public_key: &[u8], message: &[u8], signature: &[u8]) -> Result<(), InvalidSignature> {
                use signature::Verifier;
                let key = rsa::$scheme::VerifyingKey::<$digest>::new(rsa_key(public_key)?);
                let sig = rsa::$scheme::Signature::try_from(signature).map_err(|_| InvalidSignature)?;
                key.verify(message, &sig).map_err(|_| InvalidSignature)
            }
        }

        static $name: &dyn SignatureVerificationAlgorithm = &$ty;
    };
}

rsa_verifier!(RSA_PKCS1_SHA256, RsaPkcs1Sha256, alg_id::RSA_PKCS1_SHA256, pkcs1v15, sha2::Sha256);
rsa_verifier!(RSA_PKCS1_SHA384, RsaPkcs1Sha384, alg_id::RSA_PKCS1_SHA384, pkcs1v15, sha2::Sha384);
rsa_verifier!(RSA_PKCS1_SHA512, RsaPkcs1Sha512, alg_id::RSA_PKCS1_SHA512, pkcs1v15, sha2::Sha512);
rsa_verifier!(RSA_PSS_SHA256, RsaPssSha256, alg_id::RSA_PSS_SHA256, pss, sha2::Sha256);
rsa_verifier!(RSA_PSS_SHA384, RsaPssSha384, alg_id::RSA_PSS_SHA384, pss, sha2::Sha384);
rsa_verifier!(RSA_PSS_SHA512, RsaPssSha512, alg_id::RSA_PSS_SHA512, pss, sha2::Sha512);

/// Algorithms for certificate chains (`all`) and for TLS handshake signatures (`mapping`).
static ALGORITHMS: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[
        ECDSA_P256_SHA256,
        ECDSA_P256_SHA384,
        ECDSA_P384_SHA256,
        ECDSA_P384_SHA384,
        ED25519,
        RSA_PKCS1_SHA256,
        RSA_PKCS1_SHA384,
        RSA_PKCS1_SHA512,
        RSA_PSS_SHA256,
        RSA_PSS_SHA384,
        RSA_PSS_SHA512,
    ],
    mapping: &[
        (SignatureScheme::ECDSA_NISTP384_SHA384, &[ECDSA_P384_SHA384, ECDSA_P256_SHA384]),
        (SignatureScheme::ECDSA_NISTP256_SHA256, &[ECDSA_P256_SHA256, ECDSA_P384_SHA256]),
        (SignatureScheme::ED25519, &[ED25519]),
        (SignatureScheme::RSA_PSS_SHA512, &[RSA_PSS_SHA512]),
        (SignatureScheme::RSA_PSS_SHA384, &[RSA_PSS_SHA384]),
        (SignatureScheme::RSA_PSS_SHA256, &[RSA_PSS_SHA256]),
        (SignatureScheme::RSA_PKCS1_SHA512, &[RSA_PKCS1_SHA512]),
        (SignatureScheme::RSA_PKCS1_SHA384, &[RSA_PKCS1_SHA384]),
        (SignatureScheme::RSA_PKCS1_SHA256, &[RSA_PKCS1_SHA256]),
    ],
};
