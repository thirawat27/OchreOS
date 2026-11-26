//! Device drivers.

pub mod ahci;
pub mod block;
pub mod nvme;
pub mod e1000;
pub mod pci;
#[cfg(target_arch = "x86_64")]
pub mod ps2;
pub mod usb;
pub mod virtio;

pub fn init() {
    pci::init();
    #[cfg(target_arch = "x86_64")]
    ps2::init();
    virtio::init();
    ahci::probe_all();
    nvme::probe_all();
    e1000::init();
    usb::xhci::probe_all();
}
