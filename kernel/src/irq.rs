//! Device interrupt handler registry and MSI / INTx allocation.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::sync::SpinLock;

pub type Handler = fn(usize);

const MAX_IRQ: usize = 1024;
const MAX_SHARED: usize = 4;

#[derive(Clone, Copy)]
struct Slot {
    handlers: [Option<(Handler, usize)>; MAX_SHARED],
}

static TABLE: SpinLock<[Slot; MAX_IRQ]> = SpinLock::named("irq", [Slot { handlers: [None; MAX_SHARED] }; MAX_IRQ]);
static COUNTS: [AtomicU32; MAX_IRQ] = [const { AtomicU32::new(0) }; MAX_IRQ];

/// First vector handed out for MSIs on x86.
#[cfg(target_arch = "x86_64")]
static NEXT_VECTOR: AtomicU32 = AtomicU32::new(0x40);

pub fn register(irq: u32, h: Handler, ctx: usize) {
    let mut t = TABLE.lock();
    let slot = &mut t[irq as usize];
    for s in slot.handlers.iter_mut() {
        if s.is_none() {
            *s = Some((h, ctx));
            return;
        }
    }
    panic!("irq {}: too many shared handlers", irq);
}

pub fn dispatch(irq: u32) {
    if irq as usize >= MAX_IRQ {
        return;
    }
    COUNTS[irq as usize].fetch_add(1, Ordering::Relaxed);
    // Interrupt arrival times are a cheap entropy source.
    crate::random::add_entropy(crate::hal::now_ns() ^ ((irq as u64) << 56));
    // Copy the handlers out so handlers may take other locks.
    let slot = { TABLE.lock()[irq as usize] };
    for (h, ctx) in slot.handlers.iter().flatten() {
        h(*ctx);
    }
}

pub fn count(irq: u32) -> u32 {
    COUNTS[irq as usize].load(Ordering::Relaxed)
}

/// Allocate an interrupt vector usable for MSI/MSI-X (x86). Returns the
/// vector, the MSI address and the data value.
#[cfg(target_arch = "x86_64")]
pub fn alloc_msi(h: Handler, ctx: usize) -> Option<(u32, u64, u32)> {
    let v = NEXT_VECTOR.fetch_add(1, Ordering::Relaxed);
    if v >= 0xe0 {
        return None;
    }
    register(v, h, ctx);
    let dest = crate::percpu::get(0).hw_id.load(Ordering::Relaxed) as u64;
    Some((v, 0xfee0_0000 | (dest << 12), v))
}

#[cfg(target_arch = "aarch64")]
pub fn alloc_msi(_h: Handler, _ctx: usize) -> Option<(u32, u64, u32)> {
    None
}
