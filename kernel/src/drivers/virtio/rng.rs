//! virtio entropy device (virtio 1.x, section 5.4: one request queue whose
//! device-writable buffers the device fills with random bytes).
//!
//! A kernel thread asks for 64 bytes when the device is found and mixes
//! them into the kernel's random generator (`random::add_seed`), then
//! 32 bytes every minute. The device is not trusted to be honest or fast:
//! the length it reports is capped at the buffer size, a request it does
//! not answer within 2 s is left queued (and waited for again later), and
//! what it gives is mixed into the key, never used as the key, so a broken
//! or hostile device cannot weaken what `GETRANDOM` returns.

use super::{DmaBuf, IrqSignal, Transport, Virtqueue};
use crate::drivers::pci::PciDevice;
use crate::sched;

const FIRST: usize = 64;
const RESEED: usize = 32;
const RESEED_MS: u64 = 60_000;
const TIMEOUT_MS: u64 = 2_000;

struct Rng {
    _t: Transport,
    q: Virtqueue,
    buf: DmaBuf,
    sig: &'static IrqSignal,
    has_irq: bool,
    /// A request the device has not answered yet.
    in_flight: bool,
    name: alloc::string::String,
}

unsafe impl Send for Rng {}

impl Rng {
    /// Ask for `n` bytes; returns how many arrived within the timeout (and
    /// mixes them in).
    fn fetch(&mut self, n: usize) -> usize {
        let n = n.min(self.buf.len);
        if !self.in_flight {
            self.buf.as_mut_slice()[..n].fill(0);
            if self.q.add(&[(self.buf.pa, n, true)]).is_none() {
                return 0;
            }
            self.q.kick();
            self.in_flight = true;
        }
        let q = &self.q;
        if !self.sig.wait(self.has_irq, TIMEOUT_MS, || q.has_used()) {
            return 0;
        }
        self.in_flight = false;
        let Some((_, len)) = self.q.pop_used() else { return 0 };
        // Never trust the length beyond the buffer we gave.
        let got = (len as usize).min(n);
        let bytes = &self.buf.as_slice()[..got];
        if got >= 8 && bytes.iter().all(|&b| b == bytes[0]) {
            klog!("{}: {} identical bytes, not counted", self.name, got);
            crate::random::add_seed(bytes);
            return 0;
        }
        crate::random::add_seed(bytes);
        got
    }

    fn run(mut self) {
        let got = self.fetch(FIRST);
        if got == FIRST {
            klog!("{}: {} bytes of entropy mixed into the random pool (more every {} s)", self.name, got, RESEED_MS / 1000);
        } else {
            klog!(
                "{}: only {} of {} bytes within {} ms (a slow or rate-limited device), mixed in; trying again every {} s",
                self.name,
                got,
                FIRST,
                TIMEOUT_MS,
                RESEED_MS / 1000
            );
        }
        loop {
            sched::sleep_ms(RESEED_MS);
            self.fetch(RESEED);
        }
    }
}

pub fn probe(pci: PciDevice) {
    let name = alloc::format!("virtio-rng {:02x}:{:02x}.{}", pci.bus, pci.dev, pci.func);
    let Some(mut t) = Transport::new(pci) else { return };
    if t.begin_init(0).is_none() {
        return;
    }
    let sig = IrqSignal::new();
    let has_irq = t.bind_signal(sig);
    let Some(q) = t.setup_queue(0, 4) else {
        klog!("{}: no request queue", name);
        return;
    };
    t.finish_init();
    let Some(buf) = DmaBuf::new(FIRST) else { return };
    let rng = Rng { _t: t, q, buf, sig, has_irq, in_flight: false, name };
    sched::spawn_kernel("virtio-rng", move || rng.run());
}
