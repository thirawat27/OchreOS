//! Intel AC'97 audio (ICH-style PCI controller with an AC'97 codec, e.g.
//! QEMU's `AC97`, VirtualBox's default sound card): one PCM output stream.
//!
//! Written from Intel's "Audio Codec '97" specification (mixer registers) and
//! the ICH datasheets (native audio bus master). The controller has two I/O
//! BARs: the codec mixer (NAM, BAR0) and the bus master (NABM, BAR1). Playback
//! runs a ring of 32 buffer descriptors, one ~10 ms period each; the driver
//! keeps a few queued by advancing the last-valid index (LVI) and polls the
//! current index (CIV) for completed ones. I/O ports exist on x86 only; on
//! other architectures the device is left alone.
//!
//! Format: 48 kHz (the AC'97 base rate; variable rate is enabled and set to
//! 48000 when the codec has it), 16-bit, stereo.

use alloc::boxed::Box;

use crate::arch::port::{inb, inl, inw, outb, outl, outw};
use crate::audio::{Driver, Format};
use crate::drivers::pci::PciDevice;
use crate::drivers::virtio::{DmaBuf, dma_barrier};

// ---- mixer (NAM) registers
const NAM_RESET: u16 = 0x00;
const NAM_MASTER_VOL: u16 = 0x02;
const NAM_PCM_OUT_VOL: u16 = 0x18;
const NAM_EXT_ID: u16 = 0x28;
const NAM_EXT_CTRL: u16 = 0x2a;
const NAM_FRONT_RATE: u16 = 0x2c;

// ---- bus master (NABM) registers: PCM out box at 0x10
const PO_BDBAR: u16 = 0x10;
const PO_CIV: u16 = 0x14;
const PO_LVI: u16 = 0x15;
const PO_SR: u16 = 0x16;
const PO_CR: u16 = 0x1b;
const GLOB_CNT: u16 = 0x2c;
const GLOB_STA: u16 = 0x30;

const CR_RUN: u8 = 1 << 0;
const CR_RESET: u8 = 1 << 1;
const SR_DCH: u16 = 1 << 0; // DMA halted
const SR_CLEAR: u16 = 0x1c; // LVBCI | BCIS | FIFOE (write 1 to clear)
const GLOB_CNT_COLD: u32 = 1 << 1; // 1 = cold reset de-asserted
const GLOB_STA_PCR: u32 = 1 << 8; // primary codec ready

/// Buffer descriptor ring.
const NDESC: usize = 32;
/// Periods kept queued (~80 ms).
const QUEUE: usize = 8;
const RATE: u32 = 48_000;
const PERIOD_FRAMES: usize = 480;

struct Ac97 {
    nabm: u16,
    bdl: DmaBuf,
    data: DmaBuf,
    /// Next descriptor to fill.
    wr: usize,
    /// Periods queued since start, for priming.
    primed: usize,
    running: bool,
}

impl Ac97 {
    fn period_bytes(&self) -> usize {
        PERIOD_FRAMES * 4
    }

    /// Descriptors filled but not yet finished by the hardware.
    fn queued(&self) -> usize {
        if !self.running {
            return self.primed;
        }
        let civ = unsafe { inb(self.nabm + PO_CIV) } as usize % NDESC;
        (self.wr + NDESC - civ) % NDESC
    }

    fn reset_box(&self) {
        unsafe {
            outb(self.nabm + PO_CR, 0);
            outb(self.nabm + PO_CR, CR_RESET);
            for _ in 0..1000 {
                if inb(self.nabm + PO_CR) & CR_RESET == 0 {
                    break;
                }
                crate::hal::udelay(10);
            }
            outw(self.nabm + PO_SR, SR_CLEAR);
        }
    }
}

impl Driver for Ac97 {
    fn name(&self) -> &'static str {
        "ac97"
    }
    fn format(&self) -> Format {
        Format { rate: RATE, channels: 2 }
    }
    fn period_frames(&self) -> usize {
        PERIOD_FRAMES
    }

    fn start(&mut self) -> Result<(), ()> {
        self.reset_box();
        let pb = self.period_bytes();
        for i in 0..NDESC {
            let e = i * 8;
            unsafe {
                self.bdl.ptr::<u32>(e).write_volatile((self.data.pa + i * pb) as u32);
                // Length in 16-bit samples; no interrupt (the driver polls).
                self.bdl.ptr::<u16>(e + 4).write_volatile((pb / 2) as u16);
                self.bdl.ptr::<u16>(e + 6).write_volatile(0);
            }
        }
        dma_barrier();
        unsafe {
            outl(self.nabm + PO_BDBAR, self.bdl.pa as u32);
        }
        self.wr = 0;
        self.primed = 0;
        self.running = false;
        Ok(())
    }

    fn stop(&mut self) {
        self.reset_box();
        self.running = false;
    }

    fn wait_ready(&mut self, timeout_ms: u64) -> usize {
        let deadline = crate::hal::now_ns() + timeout_ms * 1_000_000;
        loop {
            // After an underrun the engine halts: restart it with what is queued.
            if self.running && unsafe { inw(self.nabm + PO_SR) } & SR_DCH != 0 {
                unsafe {
                    outw(self.nabm + PO_SR, SR_CLEAR);
                    outb(self.nabm + PO_CR, CR_RUN);
                }
            }
            let free = QUEUE.saturating_sub(self.queued());
            if free > 0 || crate::hal::now_ns() >= deadline {
                return free;
            }
            crate::sched::sleep_ms(2);
        }
    }

    fn submit(&mut self, samples: &[i16]) -> Result<(), ()> {
        let pb = self.period_bytes();
        let n = (samples.len() * 2).min(pb);
        let dst = &mut self.data.as_mut_slice()[self.wr * pb..(self.wr + 1) * pb];
        let src = unsafe { core::slice::from_raw_parts(samples.as_ptr() as *const u8, n) };
        dst[..n].copy_from_slice(src);
        dst[n..].fill(0);
        dma_barrier();
        unsafe { outb(self.nabm + PO_LVI, self.wr as u8) };
        self.wr = (self.wr + 1) % NDESC;
        if !self.running {
            self.primed += 1;
            if self.primed >= 2 {
                unsafe { outb(self.nabm + PO_CR, CR_RUN) };
                self.running = true;
            }
        }
        Ok(())
    }
}

/// Set up an AC'97 controller (PCI class 04.01) and register it as the sound
/// device if none is registered yet.
pub fn probe(pci: PciDevice) {
    if crate::audio::present() {
        return;
    }
    let (Some((nam, _, true)), Some((nabm, _, true))) = (pci.bar(0), pci.bar(1)) else {
        klog!("ac97: {:04x}:{:04x} has no I/O BARs", pci.vendor, pci.device);
        return;
    };
    let (nam, nabm) = (nam as u16, nabm as u16);
    pci.enable(false);
    unsafe {
        // Cold reset, then wait for the primary codec.
        outl(nabm + GLOB_CNT, 0);
        crate::hal::udelay(100);
        outl(nabm + GLOB_CNT, GLOB_CNT_COLD);
        let mut ready = false;
        for _ in 0..200 {
            if inl(nabm + GLOB_STA) & GLOB_STA_PCR != 0 {
                ready = true;
                break;
            }
            // Probing runs before the scheduler: busy-wait, never sleep.
            crate::hal::udelay(1000);
        }
        if !ready {
            klog!("ac97: codec not ready");
            return;
        }
        outw(nam + NAM_RESET, 0);
        crate::hal::udelay(1000);
        // 0 dB, unmuted.
        outw(nam + NAM_MASTER_VOL, 0x0000);
        outw(nam + NAM_PCM_OUT_VOL, 0x0808);
        if inw(nam + NAM_EXT_ID) & 1 != 0 {
            outw(nam + NAM_EXT_CTRL, inw(nam + NAM_EXT_CTRL) | 1);
            outw(nam + NAM_FRONT_RATE, RATE as u16);
        }
    }
    let rate = unsafe { inw(nam + NAM_FRONT_RATE) };
    let (Some(bdl), Some(data)) = (DmaBuf::new(NDESC * 8), DmaBuf::new(NDESC * PERIOD_FRAMES * 4)) else {
        klog!("ac97: out of memory");
        return;
    };
    if (bdl.pa | (data.pa + data.len)) >> 32 != 0 {
        klog!("ac97: DMA buffers above 4 GiB");
        return;
    }
    let dev = Ac97 { nabm, bdl, data, wr: 0, primed: 0, running: false };
    dev.reset_box();
    klog!("ac97: {:04x}:{:04x}, mixer {:#x}, bus master {:#x}, rate {} Hz", pci.vendor, pci.device, nam, nabm, rate);
    crate::audio::register(Box::new(dev));
}
