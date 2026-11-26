//! Device drivers.

pub mod block;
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
    usb::xhci::probe_all();
}
