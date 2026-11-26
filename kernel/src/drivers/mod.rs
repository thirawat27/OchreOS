//! Device drivers.

pub mod block;
pub mod hda;
pub mod pci;
#[cfg(target_arch = "x86_64")]
pub mod ps2;
pub mod virtio;

pub fn init() {
    pci::init();
    #[cfg(target_arch = "x86_64")]
    ps2::init();
    virtio::init();
    // Intel HD Audio controllers (class 04.03); the first sound device wins.
    for d in pci::find(|d| d.class == 0x04 && d.subclass == 0x03) {
        hda::probe(d);
    }
}
