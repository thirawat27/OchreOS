//! virtio-blk disk driver.

use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicUsize, Ordering};

use super::{DmaBuf, IrqSignal, Transport, Virtqueue};
use crate::drivers::block::BlockDevice;
use crate::drivers::pci::PciDevice;
use crate::sched::Mutex;

const F_FLUSH: u64 = 1 << 9;
static COUNT: AtomicUsize = AtomicUsize::new(0);
const MAX_XFER: usize = 128 * 1024;

struct Inner {
    q: Virtqueue,
    req: DmaBuf, // header (16 bytes) + status (1 byte) at 16
    data: DmaBuf,
}

pub struct VirtioBlk {
    _t: Transport,
    inner: Mutex<Inner>,
    sig: &'static IrqSignal,
    has_irq: bool,
    sectors: u64,
    flush: bool,
    name: String,
}

unsafe impl Send for VirtioBlk {}
unsafe impl Sync for VirtioBlk {}

impl VirtioBlk {
    fn request(&self, kind: u32, lba: u64, buf_len: usize, inner: &mut Inner) -> Result<(), ()> {
        unsafe {
            let h = inner.req.ptr::<u32>(0);
            h.write_volatile(kind);
            h.add(1).write_volatile(0);
            (inner.req.ptr::<u64>(8)).write_volatile(lba);
            inner.req.ptr::<u8>(16).write_volatile(0xff);
        }
        let dev_writes = kind == 0;
        let r = if buf_len > 0 {
            inner.q.add(&[(inner.req.pa, 16, false), (inner.data.pa, buf_len, dev_writes), (inner.req.pa + 16, 1, true)])
        } else {
            inner.q.add(&[(inner.req.pa, 16, false), (inner.req.pa + 16, 1, true)])
        };
        r.ok_or(())?;
        inner.q.kick();
        let q = &inner.q;
        if !self.sig.wait(self.has_irq, 10_000, || q.has_used()) {
            klog!("{}: request timeout", self.name);
            return Err(());
        }
        while inner.q.pop_used().is_some() {}
        let st = unsafe { inner.req.ptr::<u8>(16).read_volatile() };
        if st == 0 { Ok(()) } else { Err(()) }
    }
}

impl BlockDevice for VirtioBlk {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn sectors(&self) -> u64 {
        self.sectors
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        if !crate::drivers::block::in_range(lba, buf.len(), self.sectors) {
            return Err(());
        }
        let mut inner = self.inner.lock();
        let mut done = 0;
        while done < buf.len() {
            let n = (buf.len() - done).min(MAX_XFER);
            self.request(0, lba + (done / 512) as u64, n, &mut inner)?;
            buf[done..done + n].copy_from_slice(&inner.data.as_slice()[..n]);
            done += n;
        }
        Ok(())
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        if !crate::drivers::block::in_range(lba, buf.len(), self.sectors) {
            return Err(());
        }
        let mut inner = self.inner.lock();
        let mut done = 0;
        while done < buf.len() {
            let n = (buf.len() - done).min(MAX_XFER);
            inner.data.as_mut_slice()[..n].copy_from_slice(&buf[done..done + n]);
            self.request(1, lba + (done / 512) as u64, n, &mut inner)?;
            done += n;
        }
        Ok(())
    }
    fn flush(&self) -> Result<(), ()> {
        if !self.flush {
            return Ok(());
        }
        let mut inner = self.inner.lock();
        self.request(4, 0, 0, &mut inner)
    }
}

pub fn probe(pci: PciDevice) {
    let Some(mut t) = Transport::new(pci) else { return };
    let Some(feat) = t.begin_init(F_FLUSH) else { return };
    let sectors = t.cfg64(0);
    let sig = IrqSignal::new();
    let has_irq = t.bind_signal(sig);
    let Some(q) = t.setup_queue(0, 64) else { return };
    t.finish_init();
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    let dev = Arc::new(VirtioBlk {
        _t: t,
        inner: Mutex::new(Inner { q, req: DmaBuf::new(512).expect("oom"), data: DmaBuf::new(MAX_XFER).expect("oom") }),
        sig,
        has_irq,
        sectors,
        flush: feat & F_FLUSH != 0,
        name: alloc::format!("vd{}", (b'a' + n as u8) as char),
    });
    crate::drivers::block::register(dev);
}
