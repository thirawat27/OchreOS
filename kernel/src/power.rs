//! Shutdown and reboot (ACPI on x86, PSCI on ARM).

use crate::hal::{Arch, Platform};

pub fn shutdown() -> ! {
    klog!("power: shutting down");
    // The firmware's "prepare to sleep" for soft off.
    crate::acpi_ns::prepare_sleep(5);
    <Arch as Platform>::shutdown()
}

pub fn reboot() -> ! {
    klog!("power: rebooting");
    <Arch as Platform>::reboot()
}
