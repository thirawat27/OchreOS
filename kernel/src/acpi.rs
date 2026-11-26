//! ACPI static table parsing. The AML in the DSDT and SSDTs is interpreted
//! by `crate::aml`; `_S5` is also found here by a byte-pattern scan of the
//! DSDT, the fallback when the interpreter cannot load the namespace.

use alloc::vec::Vec;

use crate::mm::kvm;
use crate::sync::Once;

#[derive(Clone, Copy, Debug)]
pub struct GenericAddress {
    pub space: u8,
    pub address: u64,
}

fn rd_gas(b: &[u8], off: usize) -> GenericAddress {
    GenericAddress { space: b[off], address: rd64(b, off + 4) }
}

pub fn rd16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
pub fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
pub fn rd64(b: &[u8], o: usize) -> u64 {
    rd32(b, o) as u64 | (rd32(b, o + 4) as u64) << 32
}

#[derive(Default, Debug)]
pub struct Info {
    pub tables: Vec<([u8; 4], usize)>, // signature, physical address
    // MADT (x86)
    pub lapic_base: u64,
    pub lapic_ids: Vec<u32>,
    pub ioapics: Vec<(u32, u64, u32)>,  // id, address, gsi base
    pub overrides: Vec<(u8, u32, u16)>, // isa irq, gsi, flags
    // MADT (arm)
    pub gicd_base: u64,
    pub gic_version: u8,
    pub gicr_base: u64,
    pub gicc_base: u64,
    pub mpidrs: Vec<u64>,
    // MCFG
    pub ecam: Vec<(u64, u16, u8, u8)>, // base, segment, start bus, end bus
    // FADT
    pub pm1a_cnt: u32,
    pub pm1b_cnt: u32,
    /// Fixed-feature event registers (status, then enable) and their length.
    pub pm1a_evt: u32,
    pub pm1_evt_len: u8,
    /// SCI interrupt (ISA IRQ on PCs), SMI command port and the value that
    /// switches the chipset into ACPI mode.
    pub sci_int: u16,
    pub smi_cmd: u32,
    pub acpi_enable: u8,
    /// FADT flags (bit 4: power button is a device, bit 20: hardware-reduced).
    pub fadt_flags: u32,
    pub reset_reg: Option<GenericAddress>,
    pub reset_value: u8,
    pub dsdt: u64,
    pub arm_boot_flags: u16,
    pub century: u8,
    // HPET
    pub hpet_base: u64,
    // SPCR
    pub uart: Option<GenericAddress>,
    pub uart_type: u8,
    pub uart_irq: u32,
    // \_S5
    pub s5: Option<(u8, u8)>,
    // GTDT (arm): INTID of the EL1 virtual timer
    pub virt_timer_gsiv: u32,
    // OEM ID / OEM table ID of the XSDT/RSDT ("BOCHS "/"BXPC    " on QEMU,
    // "RPIFDN"/"RPI4    " on the Raspberry Pi 4 UEFI firmware)
    pub oem_id: [u8; 6],
    pub oem_table_id: [u8; 8],
}

static INFO: Once<Info> = Once::new();

pub fn info() -> Option<&'static Info> {
    INFO.get()
}

/// The bytes of the table at physical address `pa` (header included).
pub fn table(pa: usize) -> &'static [u8] {
    map_table(pa)
}

fn map_table(pa: usize) -> &'static [u8] {
    let hdr = kvm::map_normal(pa, 36);
    let len = unsafe { core::ptr::read_unaligned((hdr + 4) as *const u32) } as usize;
    let va = kvm::map_normal(pa, len.max(36));
    unsafe { core::slice::from_raw_parts(va as *const u8, len.max(36)) }
}

/// Parse the tables starting at the RSDP (physical address). Idempotent: on
/// AArch64 the tables are parsed early to find the console UART.
pub fn init(rsdp_pa: usize) {
    if INFO.is_init() {
        return;
    }
    let mut info = Info::default();
    let r = unsafe { core::slice::from_raw_parts(kvm::map_normal(rsdp_pa, 36) as *const u8, 36) };
    if &r[0..8] != b"RSD PTR " {
        klog!("acpi: bad RSDP signature");
        return;
    }
    let rev = r[15];
    let (root, entry_size) = if rev >= 2 && rd64(r, 24) != 0 { (rd64(r, 24) as usize, 8) } else { (rd32(r, 16) as usize, 4) };
    let sdt = map_table(root);
    info.oem_id.copy_from_slice(&sdt[10..16]);
    info.oem_table_id.copy_from_slice(&sdt[16..24]);
    let n = (sdt.len() - 36) / entry_size;
    for i in 0..n {
        let pa = if entry_size == 8 { rd64(sdt, 36 + i * 8) as usize } else { rd32(sdt, 36 + i * 4) as usize };
        if pa == 0 {
            continue;
        }
        let t = map_table(pa);
        let mut sig = [0u8; 4];
        sig.copy_from_slice(&t[0..4]);
        info.tables.push((sig, pa));
        match &sig {
            b"APIC" => parse_madt(&mut info, t),
            b"MCFG" => {
                let cnt = (t.len() - 44) / 16;
                for j in 0..cnt {
                    let o = 44 + j * 16;
                    info.ecam.push((rd64(t, o), rd16(t, o + 8), t[o + 10], t[o + 11]));
                }
            }
            b"FACP" => parse_fadt(&mut info, t),
            b"HPET" => info.hpet_base = rd64(t, 44),
            b"GTDT" if t.len() >= 72 => info.virt_timer_gsiv = rd32(t, 64),
            b"SPCR" => {
                info.uart_type = t[36];
                info.uart = Some(rd_gas(t, 40));
                info.uart_irq = rd32(t, 54);
            }
            _ => {}
        }
    }
    if info.dsdt != 0 {
        let d = map_table(info.dsdt as usize);
        info.s5 = find_s5(d);
    }
    let sigs: Vec<&str> = info.tables.iter().map(|(s, _)| core::str::from_utf8(s).unwrap_or("?")).collect();
    let oem = core::str::from_utf8(&info.oem_id).unwrap_or("?");
    klog!("acpi: rev {} oem '{}' tables {:?}", rev, oem.trim_end(), sigs);
    INFO.set(info);
}

fn parse_madt(info: &mut Info, t: &[u8]) {
    info.lapic_base = rd32(t, 36) as u64;
    let mut o = 44;
    while o + 2 <= t.len() {
        let kind = t[o];
        let len = t[o + 1] as usize;
        if len < 2 || o + len > t.len() {
            break;
        }
        let e = &t[o..o + len];
        match kind {
            0 => {
                // processor local APIC: flags bit0 enabled, bit1 online capable
                let flags = rd32(e, 4);
                if flags & 3 != 0 {
                    info.lapic_ids.push(e[3] as u32);
                }
            }
            1 => info.ioapics.push((e[2] as u32, rd32(e, 4) as u64, rd32(e, 8))),
            2 => info.overrides.push((e[3], rd32(e, 4), rd16(e, 8))),
            5 => info.lapic_base = rd64(e, 4),
            9 => {
                let flags = rd32(e, 8);
                if flags & 3 != 0 {
                    info.lapic_ids.push(rd32(e, 4));
                }
            }
            0xb => {
                // GICC
                if len >= 76 {
                    info.gicc_base = rd64(e, 32);
                    let gicr = rd64(e, 60);
                    if gicr != 0 && info.gicr_base == 0 {
                        info.gicr_base = gicr;
                    }
                    info.mpidrs.push(rd64(e, 68));
                }
            }
            0xc => {
                // GICD
                info.gicd_base = rd64(e, 8);
                info.gic_version = e[20];
            }
            0xe => {
                // GICR range
                if info.gicr_base == 0 || rd64(e, 4) < info.gicr_base {
                    info.gicr_base = rd64(e, 4);
                }
            }
            _ => {}
        }
        o += len;
    }
}

fn parse_fadt(info: &mut Info, t: &[u8]) {
    let len = t.len();
    info.dsdt = rd32(t, 40) as u64;
    if len >= 148 && rd64(t, 140) != 0 {
        info.dsdt = rd64(t, 140);
    }
    info.pm1a_cnt = rd32(t, 64);
    info.pm1b_cnt = rd32(t, 68);
    info.sci_int = rd16(t, 46);
    info.smi_cmd = rd32(t, 48);
    info.acpi_enable = t[52];
    info.pm1a_evt = rd32(t, 56);
    if len > 88 {
        info.pm1_evt_len = t[88];
    }
    if len >= 116 {
        info.fadt_flags = rd32(t, 112);
    }
    // Prefer the X_PM1a_EVT_BLK GAS if the legacy field is empty.
    if info.pm1a_evt == 0 && len >= 160 {
        info.pm1a_evt = rd64(t, 148 + 4) as u32;
    }
    if len > 108 {
        info.century = t[108];
    }
    if len >= 129 {
        let flags = rd32(t, 112);
        if flags & (1 << 10) != 0 {
            info.reset_reg = Some(rd_gas(t, 116));
            info.reset_value = t[128];
        }
    }
    if len >= 131 {
        info.arm_boot_flags = rd16(t, 129);
    }
    // Prefer the X_PM1a_CNT_BLK GAS if the legacy field is empty.
    if info.pm1a_cnt == 0 && len >= 184 {
        info.pm1a_cnt = rd64(t, 172 + 4) as u32;
    }
}

/// Find `\_S5_` package and return (SLP_TYPa, SLP_TYPb).
fn find_s5(d: &[u8]) -> Option<(u8, u8)> {
    let pos = d.windows(4).position(|w| w == b"_S5_")?;
    let mut i = pos + 4;
    if d.get(i)? != &0x12 {
        return None; // PackageOp
    }
    i += 1;
    // PkgLength
    let lead = *d.get(i)?;
    i += 1 + ((lead >> 6) as usize);
    i += 1; // NumElements
    let val = |i: &mut usize| -> Option<u8> {
        let b = *d.get(*i)?;
        *i += 1;
        match b {
            0x0a => {
                let v = *d.get(*i)?;
                *i += 1;
                Some(v)
            }
            0x00 => Some(0),
            0x01 => Some(1),
            0xff => Some(0xff),
            _ => Some(b),
        }
    };
    let a = val(&mut i)?;
    let b = val(&mut i).unwrap_or(0);
    Some((a, b))
}
