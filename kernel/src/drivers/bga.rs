//! Bochs graphics adapter ("BGA"): QEMU's standard VGA (`-vga std`, PCI
//! 1234:1111), `bochs-display`, and VirtualBox's VBoxVGA (80ee:beef).
//!
//! The firmware leaves a linear framebuffer in one fixed mode. These adapters
//! also have the Bochs "DISPI" registers, which switch the mode at run time, so
//! the Display settings and `res` work without virtio-gpu. QEMU exposes the
//! registers as 16-bit MMIO words at offset 0x500 of BAR 2; VirtualBox (and
//! QEMU on x86) also through the index/data I/O ports 0x1ce/0x1cf.
//!
//! The framebuffer is BAR 0 (VRAM), mapped write-combining once. A mode must fit
//! in VRAM and its width must be a multiple of 8 (QEMU ignores other widths).
//!
//! Register layout as documented by Bochs `vbe.h` and QEMU `hw/display/vga.c`.

use abi::Rect;
use gfx::Px;

use super::pci::{self, PciDevice};
use crate::boot::Framebuffer;
use crate::mm::kvm;
use crate::wm::display::{Display, LinearFb};

const ID: u16 = 0;
const XRES: u16 = 1;
const YRES: u16 = 2;
const BPP: u16 = 3;
const ENABLE: u16 = 4;
const VIRT_WIDTH: u16 = 6;

const ENABLED: u16 = 0x01;
const LFB_ENABLED: u16 = 0x40;
/// Oldest interface version with 32 bpp and a linear framebuffer.
const ID_MIN: u16 = 0xb0c4;
const ID_MAX: u16 = 0xb0cf;

enum Regs {
    Mmio(usize),
    #[cfg(target_arch = "x86_64")]
    Ports,
}

impl Regs {
    fn read(&self, index: u16) -> u16 {
        match self {
            Regs::Mmio(base) => unsafe { ((base + 0x500 + index as usize * 2) as *const u16).read_volatile() },
            #[cfg(target_arch = "x86_64")]
            Regs::Ports => unsafe {
                crate::arch::x86_64::port::outw(0x1ce, index);
                crate::arch::x86_64::port::inw(0x1cf)
            },
        }
    }
    fn write(&self, index: u16, v: u16) {
        match self {
            Regs::Mmio(base) => unsafe { ((base + 0x500 + index as usize * 2) as *mut u16).write_volatile(v) },
            #[cfg(target_arch = "x86_64")]
            Regs::Ports => unsafe {
                crate::arch::x86_64::port::outw(0x1ce, index);
                crate::arch::x86_64::port::outw(0x1cf, v);
            },
        }
    }
}

pub struct Bga {
    fb: LinearFb,
    regs: Regs,
    /// Virtual address of VRAM (BAR 0, write-combining) and its size.
    vram: usize,
    vram_size: usize,
}

/// The DISPI registers of `d`, if it is a Bochs-compatible adapter.
fn regs_of(d: &PciDevice) -> Option<Regs> {
    match (d.vendor, d.device) {
        (0x1234, 0x1111) => {
            if let Some((_, _, false)) = d.bar(2) {
                return d.map_bar(2).map(Regs::Mmio);
            }
            #[cfg(target_arch = "x86_64")]
            return Some(Regs::Ports);
            #[cfg(not(target_arch = "x86_64"))]
            None
        }
        #[cfg(target_arch = "x86_64")]
        (0x80ee, 0xbeef) => Some(Regs::Ports),
        _ => None,
    }
}

/// Wrap the firmware framebuffer in a mode-switching display when it lives on a
/// Bochs-compatible adapter; `None` leaves the plain framebuffer.
pub fn wrap(boot_fb: &Framebuffer) -> Option<Bga> {
    if boot_fb.bpp != 32 {
        return None;
    }
    let fb_pa = boot_fb.virt.checked_sub(crate::mm::hhdm())?;
    for d in pci::find(|d| d.class == 0x03) {
        let Some((vram_pa, vram_size, false)) = d.bar(0) else { continue };
        // The adapter that holds the firmware framebuffer.
        if !(vram_pa..vram_pa + vram_size).contains(&fb_pa) {
            continue;
        }
        let Some(regs) = regs_of(&d) else { continue };
        let id = regs.read(ID);
        if !(ID_MIN..=ID_MAX).contains(&id) {
            klog!("display: {:04x}:{:04x} has no usable DISPI interface (id {:#x})", d.vendor, d.device, id);
            return None;
        }
        d.enable(false);
        let base = kvm::map_wc(vram_pa, vram_size);
        // Keep showing the firmware mode; the window server switches on request.
        let off = fb_pa - vram_pa;
        klog!("display: Bochs VGA {:04x}:{:04x}, {} MiB VRAM, DISPI {:#x}", d.vendor, d.device, vram_size >> 20, id);
        return Some(Bga {
            fb: LinearFb {
                base: (base + off) as *mut u32,
                width: boot_fb.width as u32,
                height: boot_fb.height as u32,
                stride: boot_fb.pitch / 4,
                shifts: boot_fb.shifts,
            },
            regs,
            vram: base,
            vram_size,
        });
    }
    None
}

impl Display for Bga {
    fn size(&self) -> (u32, u32) {
        (self.fb.width, self.fb.height)
    }
    fn present(&mut self, back: &[Px], stride: usize, r: Rect) {
        self.fb.present(back, stride, r);
    }
    fn set_mode(&mut self, w: u32, h: u32) -> bool {
        if !w.is_multiple_of(8) || w > 0xffff || h > 0xffff || (w as usize) * (h as usize) * 4 > self.vram_size {
            return false;
        }
        let r = &self.regs;
        r.write(ENABLE, 0);
        r.write(XRES, w as u16);
        r.write(YRES, h as u16);
        r.write(BPP, 32);
        r.write(ENABLE, ENABLED | LFB_ENABLED);
        let (gw, gh) = (r.read(XRES) as u32, r.read(YRES) as u32);
        if (gw, gh) != (w, h) {
            klog!("display: Bochs VGA refused {}x{} (now {}x{})", w, h, gw, gh);
            return false;
        }
        let vw = r.read(VIRT_WIDTH) as usize;
        // DISPI modes start at VRAM offset 0 (the firmware's may not have).
        self.fb = LinearFb { base: self.vram as *mut u32, width: w, height: h, stride: vw.max(w as usize), shifts: (16, 8, 0) };
        klog!("display: Bochs VGA {}x{}", w, h);
        true
    }
    fn name(&self) -> &'static str {
        "Bochs VGA"
    }
    fn linear_fb(&self) -> Option<(*mut u32, usize)> {
        self.fb.linear_fb()
    }
}
