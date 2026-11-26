//! Board discovery for AArch64: combines ACPI (MADT, SPCR, GTDT, FADT, MCFG)
//! and the device tree, with built-in defaults for QEMU `virt` and the
//! Raspberry Pi 4 (BCM2711).
//!
//! The firmware may hand over ACPI only (QEMU + AAVMF, RPi4 UEFI in "ACPI"
//! mode), a device tree only (QEMU `acpi=off`, RPi4 UEFI in "Device Tree"
//! mode) or both. ACPI wins where both describe the same thing, the device tree
//! fills the gaps, and the board defaults are the last resort.

use alloc::string::String;
use alloc::vec::Vec;

use crate::dtb::DeviceTree;
use crate::sync::Once;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Board {
    QemuVirt,
    RaspberryPi4,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UartKind {
    /// ARM PL011 (QEMU virt, RPi4 UART0 on GPIO 14/15 with `miniuart-bt`).
    Pl011,
    /// BCM2835 auxiliary "mini UART" (RPi4 UART1).
    MiniUart,
}

#[derive(Clone, Copy, Debug)]
pub struct Gic {
    pub version: u8,
    pub dist: u64,
    /// GICv3 redistributor region.
    pub redist: u64,
    /// GICv2 CPU interface.
    pub cpu: u64,
}

pub struct Platform {
    pub board: Board,
    pub name: &'static str,
    /// Where the hardware description came from ("ACPI", "DTB", "ACPI+DTB" or "defaults").
    pub source: &'static str,
    pub uart: Option<(u64, UartKind)>,
    pub gic: Gic,
    pub psci_hvc: bool,
    pub timer_irq: u32,
    /// `clock-frequency` of the DT timer node (only used if CNTFRQ_EL0 is 0).
    pub timer_freq: u32,
    /// PCIe ECAM windows: (physical base, start bus, end bus).
    pub ecam: Vec<(u64, u8, u8)>,
    /// Why PCIe is unavailable, if it is.
    pub pcie_note: Option<&'static str>,
    /// RAM ranges listed in the device tree (Limine usually strips these;
    /// the memory map is authoritative).
    pub dt_memory: Vec<(u64, u64)>,
    pub dt: Option<DeviceTree>,
}

static PLATFORM: Once<Platform> = Once::new();

pub fn get() -> Option<&'static Platform> {
    PLATFORM.get()
}

/// Copy and parse the DTB handed over by Limine (an HHDM virtual address).
fn load_dtb(va: usize) -> Option<DeviceTree> {
    let pa = va.checked_sub(crate::mm::hhdm())?;
    // Map through the kernel window: the blob may live in memory the HHDM
    // mapping does not cover.
    let hdr = crate::mm::kvm::map_normal(pa, 64);
    let size = crate::dtb::blob_size(unsafe { core::slice::from_raw_parts(hdr as *const u8, 64) })?;
    let v = crate::mm::kvm::map_normal(pa, size);
    DeviceTree::parse(unsafe { core::slice::from_raw_parts(v as *const u8, size) })
}

pub fn detect(b: &crate::boot::BootInfo) -> &'static Platform {
    let dt = b.dtb.and_then(load_dtb);
    if let Some(r) = b.rsdp {
        crate::acpi::init(r);
    }
    let acpi = crate::acpi::info();
    let p = discover(dt, acpi);
    PLATFORM.set(p);
    PLATFORM.get().unwrap()
}

const GICV2_COMPAT: &[&str] = &["arm,gic-400", "arm,cortex-a15-gic", "arm,cortex-a9-gic", "arm,cortex-a7-gic", "arm,gic-v2"];
const GICV3_COMPAT: &[&str] = &["arm,gic-v3"];
const RPI4_COMPAT: &[&str] = &["brcm,bcm2711", "raspberrypi,4-model-b", "raspberrypi,400", "raspberrypi,4-compute-module"];

fn discover(dt: Option<DeviceTree>, acpi: Option<&'static crate::acpi::Info>) -> Platform {
    // ---- board ----
    let dt_board = dt.as_ref().and_then(|t| {
        let mut c = t.root_compatible();
        if c.any(|s| s == "linux,dummy-virt") {
            Some(Board::QemuVirt)
        } else if t.root_compatible().any(|s| RPI4_COMPAT.contains(&s)) {
            Some(Board::RaspberryPi4)
        } else if t.root_compatible().next().is_some() {
            Some(Board::Other)
        } else {
            None // empty tree created by the bootloader
        }
    });
    let acpi_board = acpi.map(|i| {
        // The GIC-400 distributor at 0xff84_1000 is specific to the BCM2711.
        if &i.oem_id == b"RPIFDN" || i.oem_table_id.starts_with(b"RPI4") || i.gicd_base == 0xff84_1000 {
            Board::RaspberryPi4
        } else if &i.oem_id == b"BOCHS " || &i.oem_table_id == b"BXPC    " {
            Board::QemuVirt
        } else {
            Board::Other
        }
    });
    let dt_useful = dt_board.is_some();
    let board = dt_board.or(acpi_board).unwrap_or(Board::QemuVirt);
    let source = match (acpi.is_some(), dt_useful) {
        (true, true) => "ACPI+DTB",
        (true, false) => "ACPI",
        (false, true) => "DTB",
        _ => "defaults",
    };
    let name: &'static str = match (dt.as_ref().and_then(|t| t.model()), board) {
        (Some(m), _) if !m.is_empty() && m != "linux,dummy-virt" => m,
        (_, Board::QemuVirt) => "QEMU virt",
        (_, Board::RaspberryPi4) => "Raspberry Pi 4",
        _ => "ARM64",
    };

    // ---- UART ----
    let mut uart = None;
    if let Some(i) = acpi {
        if let Some(g) = i.uart {
            if g.address != 0 && g.space == 0 {
                // SPCR interface types: 3 = PL011, 0xd/0xe = SBSA generic (PL011 subset), 0x10 = BCM2835 mini UART
                match i.uart_type {
                    0x03 | 0x0d | 0x0e => uart = Some((g.address, UartKind::Pl011)),
                    0x10 => uart = Some((g.address, UartKind::MiniUart)),
                    t => klog!("platform: SPCR UART type {:#x} at {:#x} not supported", t, g.address),
                }
            }
        }
    }
    if uart.is_none() {
        if let Some(t) = dt.as_ref() {
            let kind = |n: usize| {
                if t.is_compatible(n, &["arm,pl011", "arm,sbsa-uart"]) {
                    Some(UartKind::Pl011)
                } else if t.is_compatible(n, &["brcm,bcm2835-aux-uart"]) {
                    Some(UartKind::MiniUart)
                } else {
                    None
                }
            };
            // /chosen stdout-path first, then the first enabled PL011, then a mini UART.
            let chosen = t.child(0, "chosen").and_then(|c| t.prop_str(c, "stdout-path").or_else(|| t.prop_str(c, "linux,stdout-path")));
            let stdout = chosen.and_then(|p| t.find_path(p)).filter(|&n| t.enabled(n) && kind(n).is_some());
            let node = stdout
                .or_else(|| t.find_compatible(&["arm,pl011", "arm,sbsa-uart"]).next())
                .or_else(|| t.find_compatible(&["brcm,bcm2835-aux-uart"]).next());
            if let Some(n) = node {
                if let (Some(&(a, _)), Some(k)) = (t.reg(n).first(), kind(n)) {
                    uart = Some((a, k));
                }
            }
        }
    }
    if uart.is_none() {
        uart = match board {
            Board::QemuVirt => Some((0x0900_0000, UartKind::Pl011)),
            Board::RaspberryPi4 => Some((0xfe20_1000, UartKind::Pl011)),
            Board::Other => None,
        };
    }

    // ---- GIC ----
    let mut gic = None;
    if let Some(i) = acpi {
        if i.gicd_base != 0 {
            let version = match i.gic_version {
                0 if i.gicr_base != 0 => 3,
                0 => 2,
                v => v,
            };
            gic = Some(Gic { version, dist: i.gicd_base, redist: i.gicr_base, cpu: i.gicc_base });
        }
    }
    if gic.is_none() {
        if let Some(t) = dt.as_ref() {
            if let Some(n) = t.find_compatible(GICV3_COMPAT).next() {
                let r = t.reg(n);
                if r.len() >= 2 {
                    gic = Some(Gic { version: 3, dist: r[0].0, redist: r[1].0, cpu: r.get(2).map(|x| x.0).unwrap_or(0) });
                }
            } else if let Some(n) = t.find_compatible(GICV2_COMPAT).next() {
                let r = t.reg(n);
                if r.len() >= 2 {
                    gic = Some(Gic { version: 2, dist: r[0].0, redist: 0, cpu: r[1].0 });
                }
            }
        }
    }
    let gic = gic.unwrap_or(match board {
        Board::RaspberryPi4 => Gic { version: 2, dist: 0xff84_1000, redist: 0, cpu: 0xff84_2000 },
        _ => Gic { version: 3, dist: 0x0800_0000, redist: 0x080a_0000, cpu: 0x0801_0000 },
    });

    // ---- PSCI conduit ----
    // FADT ARM boot flags: bit 0 = PSCI compliant, bit 1 = use HVC.
    let acpi_psci = acpi.filter(|i| i.arm_boot_flags & 1 != 0).map(|i| i.arm_boot_flags & 2 != 0);
    let dt_psci = dt.as_ref().and_then(|t| {
        let n = t.find_compatible(&["arm,psci-1.0", "arm,psci-0.2", "arm,psci"]).next().or_else(|| t.child(0, "psci"))?;
        match t.prop_str(n, "method")? {
            "hvc" => Some(true),
            "smc" => Some(false),
            _ => None,
        }
    });
    let psci_hvc = acpi_psci.or(dt_psci).unwrap_or(match board {
        Board::RaspberryPi4 => false, // TF-A at EL3
        _ => acpi.map(|i| i.arm_boot_flags == 0 || i.arm_boot_flags & 2 != 0).unwrap_or(true),
    });

    // ---- generic timer ----
    let dt_timer = dt.as_ref().and_then(|t| t.find_compatible(&["arm,armv8-timer", "arm,armv7-timer"]).next().map(|n| (t.gic_interrupts(n), t.prop_u32(n, "clock-frequency").unwrap_or(0))));
    let timer_irq = acpi
        .map(|i| i.virt_timer_gsiv)
        .filter(|&g| (16..32).contains(&g))
        .or_else(|| dt_timer.as_ref().and_then(|(irqs, _)| irqs.get(2).copied()).filter(|g| (16..32).contains(g)))
        .unwrap_or(27);
    let timer_freq = dt_timer.as_ref().map(|t| t.1).unwrap_or(0);

    // ---- PCIe ----
    let mut ecam = Vec::new();
    let mut pcie_note = None;
    if board == Board::RaspberryPi4 {
        // The BCM2711 root complex is not ECAM-compatible (config space goes
        // through an index/data window), so ignore any MCFG the firmware has.
        pcie_note = Some("BCM2711 PCIe is not ECAM-compatible; PCI (and the VL805 USB controller) is not supported");
    } else {
        if let Some(i) = acpi {
            for &(base, _seg, s, e) in &i.ecam {
                ecam.push((base, s, e));
            }
        }
        if ecam.is_empty() {
            if let Some(t) = dt.as_ref() {
                for n in t.find_compatible(&["pci-host-ecam-generic"]) {
                    if let Some(&(base, size)) = t.reg(n).first() {
                        let br = t.cells(n, "bus-range");
                        let (s, e) = if br.len() >= 2 { (br[0] as u8, br[1].min(255) as u8) } else { (0, ((size >> 20).clamp(1, 256) - 1) as u8) };
                        ecam.push((base, s, e));
                    }
                }
                if t.find_compatible(&["brcm,bcm2711-pcie", "brcm,bcm7445-pcie"]).next().is_some() && ecam.is_empty() {
                    pcie_note = Some("Broadcom STB PCIe is not ECAM-compatible; PCI is not supported");
                }
            }
        }
        if ecam.is_empty() && board == Board::QemuVirt && pcie_note.is_none() {
            ecam.push((0x40_1000_0000, 0, 255)); // QEMU virt highmem ECAM
        }
        if ecam.is_empty() && pcie_note.is_none() {
            pcie_note = Some("no ECAM (MCFG / pci-host-ecam-generic) found");
        }
    }

    // ---- memory (informational) ----
    let mut dt_memory = Vec::new();
    if let Some(t) = dt.as_ref() {
        for n in 0..t.nodes.len() {
            if t.prop_str(n, "device_type") == Some("memory") && t.enabled(n) {
                dt_memory.extend(t.reg(n));
            }
        }
    }

    Platform { board, name, source, uart, gic, psci_hvc, timer_irq, timer_freq, ecam, pcie_note, dt_memory, dt }
}

/// Log what was found (called once the console is up).
pub fn log_summary(p: &Platform) {
    let uart = match p.uart {
        Some((a, UartKind::Pl011)) => alloc::format!("PL011 at {a:#x}"),
        Some((a, UartKind::MiniUart)) => alloc::format!("mini UART at {a:#x}"),
        None => String::from("none"),
    };
    klog!(
        "platform: {} ({:?}, from {}), console {}, PSCI via {}, timer INTID {}",
        p.name,
        p.board,
        p.source,
        uart,
        if p.psci_hvc { "hvc" } else { "smc" },
        p.timer_irq
    );
    if let Some(t) = &p.dt {
        let compat: Vec<&str> = t.root_compatible().collect();
        klog!("dtb: {} nodes, compatible {:?}", t.nodes.len(), compat);
    }
    if !p.dt_memory.is_empty() {
        let total: u64 = p.dt_memory.iter().map(|m| m.1).sum();
        klog!("dtb: {} memory range(s), {} MiB", p.dt_memory.len(), total >> 20);
    }
    if let Some(n) = p.pcie_note {
        klog!("pci: {}", n);
    }
}
