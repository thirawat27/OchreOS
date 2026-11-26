//! Boot information from Limine and early memory setup.

pub mod limine;

use crate::mm::frame::Region;
use crate::mm::paging::{PageTable, flags};
use crate::mm::{self, PAGE_SIZE, align_down, align_up};

pub struct Framebuffer {
    pub virt: usize,
    pub width: usize,
    pub height: usize,
    pub pitch: usize,
    pub bpp: usize,
    pub shifts: (u8, u8, u8),
}

pub struct BootInfo {
    pub fb: Option<Framebuffer>,
    pub rsdp: Option<usize>,
    /// Device tree blob (physical address), used by the AArch64 platform layer.
    #[cfg(target_arch = "aarch64")]
    pub dtb: Option<usize>,
    pub initrd: Option<&'static [u8]>,
    /// The kernel file as loaded (for the installer) and the medium it came from.
    pub kernel_file: Option<KernelFile>,
    pub boot_unix: i64,
    pub cmdline: &'static str,
}

/// The kernel executable and the identity of the disk it was loaded from
/// (0 / all zero when unknown, e.g. a CD).
#[derive(Clone, Copy)]
pub struct KernelFile {
    pub data: &'static [u8],
    pub mbr_disk_id: u32,
    pub gpt_disk_uuid: [u8; 16],
}

const MAX_REGIONS: usize = 256;

/// Initialise physical memory, the heap and the kernel page tables.
pub fn init() -> BootInfo {
    assert!(limine::BASE_REVISION.is_supported(), "Limine base revision 3 not supported");
    let hhdm = limine::HHDM.response().expect("no HHDM").offset as usize;
    mm::set_hhdm(hhdm);
    let ka = limine::EXECUTABLE_ADDRESS.response().expect("no kernel address");
    mm::set_kernel_base(ka.physical_base as usize, ka.virtual_base as usize);

    // Copy the memory map (it lives in bootloader-reclaimable memory).
    let mm_resp = limine::MEMMAP.response().expect("no memory map");
    let mut usable = [Region { base: 0, len: 0 }; MAX_REGIONS];
    let mut all = [(0usize, 0usize, 0u64); MAX_REGIONS];
    let mut nu = 0;
    let mut na = 0;
    let mut total = 0;
    for e in mm_resp.entries() {
        if na < MAX_REGIONS {
            all[na] = (e.base as usize, e.length as usize, e.kind);
            na += 1;
        }
        if e.kind == limine::MEMMAP_USABLE && nu < MAX_REGIONS {
            usable[nu] = Region { base: e.base as usize, len: e.length as usize };
            nu += 1;
            total += e.length as usize;
        }
    }
    mm::frame::init(&usable[..nu]);
    // Initial heap: 1/8 of RAM, between 16 and 128 MiB.
    let heap = (total / 8).clamp(16 << 20, 128 << 20);
    mm::heap::init(heap);

    // Build our own kernel page tables.
    let root = mm::frame::alloc_zeroed().expect("oom");
    crate::arch::prepare_kernel_root(root);
    let pt = PageTable::from_root(root);
    for &(base, len, kind) in &all[..na] {
        let fl = match kind {
            limine::MEMMAP_USABLE
            | limine::MEMMAP_BOOTLOADER_RECLAIMABLE
            | limine::MEMMAP_EXECUTABLE_AND_MODULES
            | limine::MEMMAP_ACPI_RECLAIMABLE
            | limine::MEMMAP_ACPI_NVS => flags::WRITE | flags::GLOBAL,
            limine::MEMMAP_FRAMEBUFFER => flags::WRITE | flags::WC | flags::GLOBAL,
            _ => continue,
        };
        let s = align_down(base, PAGE_SIZE);
        let e = align_up(base + len, PAGE_SIZE);
        pt.map_range(mm::p2v(s), s, e - s, fl, true).expect("map hhdm");
    }
    // Kernel image with section permissions (W^X).
    let ks = mm::kernel_sections();
    let kv = mm::kernel_virt_base();
    let kp = mm::kernel_phys_base();
    let map_sec = |(s, e): (usize, usize), fl: usize| {
        let s = align_down(s, PAGE_SIZE);
        let e = align_up(e, PAGE_SIZE);
        pt.map_range(s, s - kv + kp, e - s, fl | flags::GLOBAL, false).expect("map kernel");
    };
    map_sec((ks.start, ks.text.0), 0);
    map_sec(ks.text, flags::EXEC);
    map_sec(ks.rodata, 0);
    map_sec(ks.data, flags::WRITE);
    crate::arch::install_kernel_root(root);
    mm::kvm::init();

    // Framebuffer
    let fb = limine::FRAMEBUFFER.response().and_then(|r| r.first()).map(|f| {
        let virt = f.address as usize;
        let phys = virt - hhdm;
        let size = f.pitch as usize * f.height as usize;
        mm::kvm::map_wc(phys, size);
        Framebuffer {
            virt,
            width: f.width as usize,
            height: f.height as usize,
            pitch: f.pitch as usize,
            bpp: f.bpp as usize,
            shifts: (f.red_mask_shift, f.green_mask_shift, f.blue_mask_shift),
        }
    });

    let initrd = limine::MODULES.response().and_then(|r| r.modules().find(|m| m.path().ends_with("initrd.tar") || m.cmdline() == "initrd")).map(|m| m.data());

    BootInfo {
        fb,
        rsdp: limine::RSDP.response().map(|r| r.address as usize).filter(|&a| a != 0).map(|a| if a >= hhdm { a - hhdm } else { a }),
        #[cfg(target_arch = "aarch64")]
        dtb: limine::DTB.response().map(|r| r.address as usize).filter(|&a| a != 0),
        initrd,
        kernel_file: limine::EXECUTABLE_FILE.response().and_then(|r| r.file()).map(|f| KernelFile {
            data: f.data(),
            mbr_disk_id: f.mbr_disk_id,
            gpt_disk_uuid: f.gpt_disk_uuid,
        }),
        boot_unix: limine::DATE_AT_BOOT.response().map(|r| r.timestamp).unwrap_or(0),
        cmdline: limine::EXECUTABLE_CMDLINE.response().map(|r| r.cmdline()).unwrap_or(""),
    }
}
