//! Device drivers.

#[cfg(target_arch = "x86_64")]
pub mod ac97;
pub mod ahci;
pub mod bga;
pub mod block;
pub mod e1000;
pub mod hda;
#[cfg(target_arch = "x86_64")]
pub mod ide;
pub mod nvme;
pub mod pci;
#[cfg(target_arch = "x86_64")]
pub mod ps2;
pub mod rtl8139;
pub mod rtl8168;
pub mod sdhci;
pub mod usb;
#[cfg(target_arch = "x86_64")]
pub mod vbox;
pub mod virtio;

/// Spin until `cond` holds or `ms` milliseconds pass (for controller
/// handshakes before interrupts or the scheduler can be relied on).
pub fn spin_until(ms: u64, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = crate::hal::now_ns() + ms * 1_000_000;
    loop {
        if cond() {
            return true;
        }
        if crate::hal::now_ns() > deadline {
            return false;
        }
        core::hint::spin_loop();
    }
}

pub fn init() {
    pci::init();
    #[cfg(target_arch = "x86_64")]
    ps2::init();
    virtio::init();
    ahci::probe_all();
    // Parallel ATA (class 01.01): I/O ports, so x86 only.
    #[cfg(target_arch = "x86_64")]
    for d in pci::find(|d| d.class == 0x01 && d.subclass == 0x01) {
        ide::probe(d);
    }
    nvme::probe_all();
    sdhci::probe_all();
    e1000::init();
    rtl8139::init();
    rtl8168::init();
    usb::xhci::probe_all();
    // Intel HD Audio controllers (class 04.03); the first sound device wins.
    for d in pci::find(|d| d.class == 0x04 && d.subclass == 0x03) {
        hda::probe(d);
    }
    // VirtualBox's VMM device (guest integration).
    #[cfg(target_arch = "x86_64")]
    for d in pci::find(|d| d.vendor == 0x80ee && d.device == 0xcafe) {
        vbox::probe(d);
    }
    // AC'97 (class 04.01): I/O ports, so x86 only.
    #[cfg(target_arch = "x86_64")]
    for d in pci::find(|d| d.class == 0x04 && d.subclass == 0x01) {
        ac97::probe(d);
    }
}
