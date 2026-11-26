//! Device drivers.

#[cfg(target_arch = "x86_64")]
pub mod ps2;

pub fn init() {
    #[cfg(target_arch = "x86_64")]
    ps2::init();
}
