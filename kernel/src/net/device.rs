//! Network interface card abstraction.
//!
//! NIC drivers implement [`NetDevice`] and hand the device to [`register`]
//! at probe time (PCI cards during `drivers::init`, USB adapters whenever
//! they are plugged in). The network thread takes ownership of one card and
//! drives it from then on, so drivers need no locking of their own: every
//! method is called from that one thread with the stack lock held (so no
//! method may sleep). Interrupt handlers must therefore not touch the device
//! state; they acknowledge the hardware and call [`notify`] to wake the
//! network thread, which then calls [`NetDevice::receive`].
//!
//! Which card is used: the network thread starts with the first registered
//! card that has a link, or the first one. The others wait as spares. When
//! the card in use reports [`NetDevice::is_gone`] (unplugged) it is dropped
//! and a spare takes over; when it has had no link for a few seconds and a
//! spare has one, they swap (the old card becomes a spare). So a phone
//! plugged in for tethering is used when the PCI card has no cable, and a
//! working PCI card is not replaced by it. Every change of card starts a new
//! interface: open sockets are closed and DHCP runs again.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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
    /// The card was unplugged: the network thread drops it.
    fn is_gone(&self) -> bool {
        false
    }
}

static PENDING: SpinLock<Vec<Box<dyn NetDevice>>> = SpinLock::named("netdevs", Vec::new());

/// Cards registered so far (the network thread notices new spares).
static REGISTERED: AtomicUsize = AtomicUsize::new(0);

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
    REGISTERED.fetch_add(1, Ordering::Relaxed);
    // The network thread may be waiting for a card, or for one with a link.
    notify();
}

/// Take the card to start with: the first registered one with a link, else
/// the first (the network thread owns it afterwards). Unplugged spares are
/// dropped.
pub(super) fn take_best() -> Option<Box<dyn NetDevice>> {
    let mut p = PENDING.lock();
    p.retain(|d| !d.is_gone());
    let i = p.iter().position(|d| d.link_up()).unwrap_or(0);
    if p.is_empty() { None } else { Some(p.remove(i)) }
}

/// Take the first spare that has a link.
pub(super) fn take_with_link() -> Option<Box<dyn NetDevice>> {
    let mut p = PENDING.lock();
    p.retain(|d| !d.is_gone());
    let i = p.iter().position(|d| d.link_up())?;
    Some(p.remove(i))
}

/// Keep a card that is no longer used as a spare.
pub(super) fn put_back(dev: Box<dyn NetDevice>) {
    PENDING.lock().push(dev);
}

/// Number of cards registered so far.
pub(super) fn registered() -> usize {
    REGISTERED.load(Ordering::Relaxed)
}

/// Names of the spare cards.
pub(super) fn spare_names() -> Vec<&'static str> {
    PENDING.lock().iter().map(|d| d.name()).collect()
}

/// Whether a card is waiting to be used.
pub(super) fn has_pending() -> bool {
    !PENDING.lock().is_empty()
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
