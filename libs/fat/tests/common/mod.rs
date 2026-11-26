//! Shared test helpers: an in-memory block device and a deterministic PRNG.
#![allow(dead_code)]

use std::cell::{Cell, RefCell};

use fat::BlockDev;

/// A `Vec<u8>`-backed block device that counts device calls.
pub struct MemDev {
    pub data: RefCell<Vec<u8>>,
    pub reads: Cell<u64>,
    pub writes: Cell<u64>,
    pub sectors_read: Cell<u64>,
}

impl MemDev {
    pub fn new(bytes: usize) -> Self {
        Self::from_vec(vec![0; bytes])
    }
    pub fn from_vec(v: Vec<u8>) -> Self {
        assert_eq!(v.len() % 512, 0);
        MemDev {
            data: RefCell::new(v),
            reads: Cell::new(0),
            writes: Cell::new(0),
            sectors_read: Cell::new(0),
        }
    }
    pub fn into_vec(self) -> Vec<u8> {
        self.data.into_inner()
    }
    pub fn reset_counters(&self) {
        self.reads.set(0);
        self.writes.set(0);
        self.sectors_read.set(0);
    }
}

impl BlockDev for MemDev {
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        assert_eq!(buf.len() % 512, 0, "unaligned read");
        let d = self.data.borrow();
        let start = lba as usize * 512;
        let end = start.checked_add(buf.len()).ok_or(())?;
        if end > d.len() {
            return Err(());
        }
        buf.copy_from_slice(&d[start..end]);
        self.reads.set(self.reads.get() + 1);
        self.sectors_read
            .set(self.sectors_read.get() + buf.len() as u64 / 512);
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        assert_eq!(buf.len() % 512, 0, "unaligned write");
        let mut d = self.data.borrow_mut();
        let start = lba as usize * 512;
        let end = start.checked_add(buf.len()).ok_or(())?;
        if end > d.len() {
            return Err(());
        }
        d[start..end].copy_from_slice(buf);
        self.writes.set(self.writes.get() + 1);
        Ok(())
    }
    fn sectors(&self) -> u64 {
        self.data.borrow().len() as u64 / 512
    }
}

/// xorshift64* PRNG.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

pub const MB: usize = 1024 * 1024;
