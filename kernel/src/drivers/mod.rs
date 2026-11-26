//! Device drivers.

pub mod block;
pub mod e1000;
pub mod pci;
#[cfg(target_arch = "x86_64")]
pub mod ps2;
pub mod virtio;

pub fn init() {
    pci::init();
    #[cfg(target_arch = "x86_64")]
    ps2::init();
    virtio::init();
    e1000::init();
}
