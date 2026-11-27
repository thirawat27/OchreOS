//! Kernel random numbers: a ChaCha20-based CSPRNG with fast key erasure.
//!
//! Seeded at boot from the CPU's hardware generator when present (RDSEED /
//! RDRAND on x86, RNDR on ARMv8.5) plus timer jitter, continuously stirred
//! with interrupt timestamps, and reseeded from an entropy device when
//! there is one (virtio-rng, [`add_seed`]). Used by `GETRANDOM` (TLS keys,
//! ...).

use core::sync::atomic::{AtomicU64, Ordering};

use crate::sync::SpinLock;

struct State {
    key: [u32; 8],
    counter: u64,
    seeded: bool,
}

static STATE: SpinLock<State> = SpinLock::new(State { key: [0; 8], counter: 0, seeded: false });
/// Entropy pool stirred from interrupt context without taking the lock.
static POOL: [AtomicU64; 4] = [const { AtomicU64::new(0x6a09_e667_f3bc_c908) }; 4];
static POOL_IDX: AtomicU64 = AtomicU64::new(0);

#[inline]
fn qr(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

/// One ChaCha20 block (RFC 8439 layout with a 64-bit counter).
pub fn chacha20_block(key: &[u32; 8], counter: u64, nonce: [u32; 2]) -> [u8; 64] {
    let mut s: [u32; 16] = [
        0x6170_7865,
        0x3320_646e,
        0x7962_2d32,
        0x6b20_6574,
        key[0],
        key[1],
        key[2],
        key[3],
        key[4],
        key[5],
        key[6],
        key[7],
        counter as u32,
        (counter >> 32) as u32,
        nonce[0],
        nonce[1],
    ];
    let init = s;
    for _ in 0..10 {
        qr(&mut s, 0, 4, 8, 12);
        qr(&mut s, 1, 5, 9, 13);
        qr(&mut s, 2, 6, 10, 14);
        qr(&mut s, 3, 7, 11, 15);
        qr(&mut s, 0, 5, 10, 15);
        qr(&mut s, 1, 6, 11, 12);
        qr(&mut s, 2, 7, 8, 13);
        qr(&mut s, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[i * 4..i * 4 + 4].copy_from_slice(&s[i].wrapping_add(init[i]).to_le_bytes());
    }
    out
}

/// Stir a value into the entropy pool (cheap; callable from interrupts).
#[inline]
pub fn add_entropy(v: u64) {
    let i = (POOL_IDX.fetch_add(1, Ordering::Relaxed) & 3) as usize;
    let old = POOL[i].load(Ordering::Relaxed);
    POOL[i].store(old.rotate_left(13) ^ v.wrapping_mul(0x9e37_79b9_7f4a_7c15), Ordering::Relaxed);
}

fn timer_jitter() -> u64 {
    // Successive clock reads differ by small, noisy amounts.
    let mut acc = 0u64;
    let mut last = crate::hal::now_ns();
    for i in 0..256u64 {
        let mut x = i;
        for _ in 0..(last & 63) {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        }
        let now = crate::hal::now_ns();
        acc = acc.rotate_left(7) ^ (now.wrapping_sub(last)) ^ x;
        last = now;
    }
    acc
}

fn seed(st: &mut State) {
    let mut material = [0u64; 8];
    for (i, m) in material.iter_mut().enumerate() {
        let hw = crate::arch::hw_random().unwrap_or(0);
        *m = hw ^ timer_jitter() ^ crate::hal::now_ns().rotate_left(i as u32 * 8) ^ (crate::time::unix_time()).rotate_left(17);
    }
    for (i, k) in st.key.iter_mut().enumerate() {
        *k ^= (material[i] ^ (material[(i + 4) % 8] >> 32)) as u32;
    }
    st.seeded = true;
    klog!("random: seeded ({})", if crate::arch::hw_random().is_some() { "hardware RNG + jitter" } else { "timer jitter" });
}

/// Mix bytes from an entropy device into the generator's key. The input is
/// combined with the secret key and the result run through ChaCha20, so a
/// device that returns predictable or chosen bytes adds nothing but takes
/// nothing away either.
pub fn add_seed(bytes: &[u8]) {
    let mut st = STATE.lock();
    if !st.seeded {
        seed(&mut st);
    }
    for chunk in bytes.chunks(32) {
        let mut k = st.key;
        for (i, b) in chunk.iter().enumerate() {
            k[i / 4] ^= (*b as u32) << (8 * (i % 4));
        }
        let block = chacha20_block(&k, st.counter, [0x7365_6564, 0x6465_7669]);
        st.counter = st.counter.wrapping_add(1);
        for i in 0..8 {
            st.key[i] = u32::from_le_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
    }
}

/// Fill `buf` with random bytes.
pub fn fill(buf: &mut [u8]) {
    let mut st = STATE.lock();
    if !st.seeded {
        seed(&mut st);
    }
    // Mix in what interrupts contributed since the last call, plus fresh hardware bits.
    for (i, p) in POOL.iter().enumerate() {
        let v = p.swap(0, Ordering::Relaxed) ^ crate::arch::hw_random().unwrap_or(0) ^ crate::hal::now_ns();
        st.key[i * 2] ^= v as u32;
        st.key[i * 2 + 1] ^= (v >> 32) as u32;
    }
    let mut off = 0;
    while off < buf.len() {
        let block = chacha20_block(&st.key, st.counter, [0x4f63_6872, 0x6520_4f53]);
        st.counter = st.counter.wrapping_add(1);
        let n = (buf.len() - off).min(64);
        buf[off..off + n].copy_from_slice(&block[..n]);
        off += n;
    }
    // Fast key erasure: the next key comes from the generator itself, so a
    // later compromise cannot reveal bytes already handed out.
    let nk = chacha20_block(&st.key, st.counter, [0x6b65_7973, 0]);
    st.counter = st.counter.wrapping_add(1);
    for i in 0..8 {
        st.key[i] = u32::from_le_bytes([nk[i * 4], nk[i * 4 + 1], nk[i * 4 + 2], nk[i * 4 + 3]]);
    }
}
