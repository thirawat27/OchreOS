//! Network interface card abstraction.
//!
//! NIC drivers implement [`NetDevice`] and hand the device to [`register`]
//! at probe time. The network thread takes ownership of the first
//! registered card and drives it from then on, so drivers need no locking
//! of their own: every method is called from that one thread with the
//! stack lock held. Interrupt handlers must therefore not touch the device
//! state; they acknowledge the hardware and call [`notify`] to wake the
//! network thread, which then calls [`NetDevice::receive`].

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::sched::WaitQueue;
use crate::sync::SpinLock;

/// Largest Ethernet frame we send or receive (without the FCS).
pub const MAX_FRAME: usize = 1514;

pub trait NetDevice: Send {
    /// Short driver name shown by `ip` (at most 16 bytes).
    fn name(&self) -> &'static str;
    /// Station (MAC) address.
    fn mac(&self) -> [u8; 6];
    /// Whether the physical link is up.
    fn link_up(&self) -> bool;
    /// True if receive completions raise an interrupt that calls [`notify`];
    /// otherwise the network thread polls the device every couple of ms.
    fn has_irq(&self) -> bool;
    /// Reclaim finished transmissions and report whether a frame can be
    /// queued right now.
    fn can_transmit(&mut self) -> bool;
    /// Queue one Ethernet frame. Returns false if the ring was full.
    fn transmit(&mut self, frame: &[u8]) -> bool;
    /// Take one received Ethernet frame, if any, and recycle its buffer.
    fn receive(&mut self) -> Option<Vec<u8>>;
}

static PENDING: SpinLock<Vec<Box<dyn NetDevice>>> = SpinLock::named("netdevs", Vec::new());

/// Set by interrupt handlers (and socket calls) to make the network thread poll.
static KICK: AtomicBool = AtomicBool::new(false);
pub(super) static NET_WQ: WaitQueue = WaitQueue::new();

/// Register a probed card. Called by drivers during `drivers::init`.
pub fn register(dev: Box<dyn NetDevice>) {
    let mac = dev.mac();
    klog!(
        "net: {} mac {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} link {}",
        dev.name(),
        mac[0],
        mac[1],
        mac[2],
        mac[3],
        mac[4],
        mac[5],
        if dev.link_up() { "up" } else { "down" }
    );
    PENDING.lock().push(dev);
}

/// Take the first registered card (the network thread owns it afterwards).
pub(super) fn take_first() -> Option<Box<dyn NetDevice>> {
    let mut p = PENDING.lock();
    if p.is_empty() { None } else { Some(p.remove(0)) }
}

/// Wake the network thread (safe from interrupt context).
pub fn notify() {
    KICK.store(true, Ordering::Release);
    NET_WQ.wake_all();
}

/// Consume a pending wake-up request.
pub(super) fn take_kick() -> bool {
    KICK.swap(false, Ordering::AcqRel)
}

pub(super) fn kicked() -> bool {
    KICK.load(Ordering::Acquire)
}
