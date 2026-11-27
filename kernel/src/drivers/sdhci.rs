//! SD card readers: SD host controllers (PCI class 08.05, the register
//! interface of the SD Host Controller Simplified Specification) with an SD
//! memory card (Physical Layer Simplified Specification). Command encoding
//! and register decoding are in the host-tested `sdcard` crate.
//!
//! Each controller gets a kernel thread that watches the card-detect state
//! (Present State, polled every half second): when a card appears it is
//! identified (CMD0, CMD8, ACMD41, CMD2, CMD3, CMD9, CMD7, 4-bit bus,
//! 512-byte blocks), registered as removable block device `sdN` and so
//! mounted on `/usb` when it holds a FAT volume, like a USB stick; when it
//! goes away the volume is unmounted and the device unregistered, and any
//! request still running fails with an error.
//!
//! Data moves through the Buffer Data Port (programmed I/O) with multiple
//! block commands and Auto CMD12; DMA is not used, so the controller's
//! 32-bit SDMA address limit does not matter. Interrupt signals stay off:
//! the status bits are polled.

use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use sdcard::{Csd, Ocr, Resp, cmd};

use crate::drivers::block::{self, BlockDevice};
use crate::drivers::pci::{self, PciDevice};
use crate::hal::now_ns;
use crate::sched::{self, Mutex};

// Registers (SD Host Controller Simplified Specification, section 2.1).
const BLOCK_SIZE: usize = 0x04;
const BLOCK_COUNT: usize = 0x06;
const ARGUMENT: usize = 0x08;
const TRANSFER_MODE: usize = 0x0c;
const COMMAND: usize = 0x0e;
const RESPONSE: usize = 0x10;
const BUFFER: usize = 0x20;
const PRESENT_STATE: usize = 0x24;
const HOST_CONTROL: usize = 0x28;
const POWER_CONTROL: usize = 0x29;
const CLOCK_CONTROL: usize = 0x2c;
const TIMEOUT_CONTROL: usize = 0x2e;
const SOFTWARE_RESET: usize = 0x2f;
const NORMAL_STATUS: usize = 0x30;
const ERROR_STATUS: usize = 0x32;
const NORMAL_ENABLE: usize = 0x34;
const ERROR_ENABLE: usize = 0x36;
const NORMAL_SIGNAL: usize = 0x38;
const ERROR_SIGNAL: usize = 0x3a;
const CAPABILITIES: usize = 0x40;
const HOST_VERSION: usize = 0xfe;

// Present State bits.
const PS_CMD_INHIBIT: u32 = 1 << 0;
const PS_DAT_INHIBIT: u32 = 1 << 1;
const PS_CARD_INSERTED: u32 = 1 << 16;
/// Write protect switch level: 1 means writing is allowed.
const PS_WRITE_ENABLED: u32 = 1 << 19;

// Normal Interrupt Status bits.
const INT_CMD_COMPLETE: u16 = 1 << 0;
const INT_TRANSFER_COMPLETE: u16 = 1 << 1;
const INT_BUFFER_WRITE_READY: u16 = 1 << 4;
const INT_BUFFER_READ_READY: u16 = 1 << 5;
const INT_CARD_INSERTION: u16 = 1 << 6;
const INT_CARD_REMOVAL: u16 = 1 << 7;
const INT_ERROR: u16 = 1 << 15;
/// Error Interrupt Status: command timeout.
const ERR_CMD_TIMEOUT: u16 = 1 << 0;

// Transfer Mode bits.
const TM_BLOCK_COUNT: u16 = 1 << 1;
const TM_AUTO_CMD12: u16 = 1 << 2;
const TM_READ: u16 = 1 << 4;
const TM_MULTI: u16 = 1 << 5;

// Software Reset bits.
const RESET_ALL: u8 = 1 << 0;
const RESET_CMD: u8 = 1 << 1;
const RESET_DAT: u8 = 1 << 2;

const CLOCK_INTERNAL_ENABLE: u16 = 1 << 0;
const CLOCK_INTERNAL_STABLE: u16 = 1 << 1;
const CLOCK_SD_ENABLE: u16 = 1 << 2;

/// Capabilities: 3.3 V support.
const CAP_3V3: u32 = 1 << 24;
/// Power Control: 3.3 V (bits 3:1 = 111) and bus power on.
const POWER_3V3_ON: u8 = 0b1111;

const BLOCK: usize = 512;
/// Blocks per read or write command (block count register is 16 bits).
const MAX_BLOCKS: usize = 128;
const CMD_TIMEOUT_MS: u64 = 1000;
const DATA_TIMEOUT_MS: u64 = 3000;
const POLL_MS: u64 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SdError {
    /// No card in the slot (or it was pulled).
    NoCard,
    /// The controller or card did not answer in time.
    Timeout,
    /// Error Interrupt Status bits.
    Controller(u16),
    /// Card status error bits of an R1 response.
    Card(u32),
    /// The request does not fit the card (address beyond 32 bits).
    Range,
}

#[derive(Clone, Copy)]
struct Mmio(usize);

impl Mmio {
    fn r8(&self, o: usize) -> u8 {
        unsafe { ((self.0 + o) as *const u8).read_volatile() }
    }
    fn r16(&self, o: usize) -> u16 {
        unsafe { ((self.0 + o) as *const u16).read_volatile() }
    }
    fn r32(&self, o: usize) -> u32 {
        unsafe { ((self.0 + o) as *const u32).read_volatile() }
    }
    fn w8(&self, o: usize, v: u8) {
        unsafe { ((self.0 + o) as *mut u8).write_volatile(v) }
    }
    fn w16(&self, o: usize, v: u16) {
        unsafe { ((self.0 + o) as *mut u16).write_volatile(v) }
    }
    fn w32(&self, o: usize, v: u32) {
        unsafe { ((self.0 + o) as *mut u32).write_volatile(v) }
    }
}

/// Poll `cond` until it holds or `ms` milliseconds passed: a few quick
/// checks first (emulated controllers answer at once), then 1 ms sleeps.
fn poll(ms: u64, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = now_ns() + ms * 1_000_000;
    let mut spins = 0;
    loop {
        if cond() {
            return true;
        }
        if now_ns() >= deadline {
            return cond();
        }
        spins += 1;
        if spins < 64 {
            core::hint::spin_loop();
        } else {
            sched::sleep_ms(1);
        }
    }
}

/// One SD host controller (one slot).
struct Host {
    name: String,
    mmio: Mmio,
    /// Specification version: 0 = 1.00, 1 = 2.00, 2 = 3.00, ...
    version: u8,
    base_hz: u32,
    caps: u32,
    /// Serialises commands and data transfers.
    io: Mutex<()>,
}

/// The card found by identification.
#[derive(Clone, Copy)]
struct CardInfo {
    rca: u16,
    high_capacity: bool,
    sectors: u64,
    read_only: bool,
    product: [u8; 5],
}

impl Host {
    fn card_present(&self) -> bool {
        self.mmio.r32(PRESENT_STATE) & PS_CARD_INSERTED != 0
    }

    fn reset(&self, bits: u8) {
        self.mmio.w8(SOFTWARE_RESET, bits);
        if !poll(100, || self.mmio.r8(SOFTWARE_RESET) & bits == 0) {
            klog!("{}: reset {:#x} did not finish", self.name, bits);
        }
    }

    /// Set the SD clock to at most `hz` (0: off).
    fn set_clock(&self, hz: u32) -> bool {
        self.mmio.w16(CLOCK_CONTROL, 0);
        if hz == 0 {
            return true;
        }
        let (bits, _) = sdcard::clock_divider(self.base_hz, hz, self.version >= 2);
        self.mmio.w16(CLOCK_CONTROL, bits | CLOCK_INTERNAL_ENABLE);
        if !poll(20, || self.mmio.r16(CLOCK_CONTROL) & CLOCK_INTERNAL_STABLE != 0) {
            klog!("{}: internal clock not stable", self.name);
            return false;
        }
        self.mmio.w16(CLOCK_CONTROL, bits | CLOCK_INTERNAL_ENABLE | CLOCK_SD_ENABLE);
        true
    }

    fn power_off(&self) {
        self.set_clock(0);
        self.mmio.w8(POWER_CONTROL, 0);
    }

    /// Clear every status bit and, after an error, reset the command and
    /// data lines so the next command starts clean.
    fn recover(&self) {
        self.mmio.w16(NORMAL_STATUS, 0xffff);
        self.mmio.w16(ERROR_STATUS, 0xffff);
        self.reset(RESET_CMD | RESET_DAT);
    }

    /// Wait for one of `bits` in Normal Interrupt Status (or an error).
    fn wait_int(&self, bits: u16, ms: u64) -> Result<(), SdError> {
        let mut st = 0;
        poll(ms, || {
            st = self.mmio.r16(NORMAL_STATUS);
            st & (bits | INT_ERROR) != 0 || !self.card_present()
        });
        if st & INT_ERROR != 0 {
            let e = self.mmio.r16(ERROR_STATUS);
            self.recover();
            return Err(SdError::Controller(e));
        }
        if st & bits != 0 {
            self.mmio.w16(NORMAL_STATUS, st & bits);
            return Ok(());
        }
        self.recover();
        if !self.card_present() {
            return Err(SdError::NoCard);
        }
        Err(SdError::Timeout)
    }

    /// Send a command; with `data` the transfer mode and block count are
    /// set up for that many 512-byte blocks. Returns the Response registers.
    fn command(&self, index: u8, arg: u32, resp: Resp, data: Option<(u16, bool)>) -> Result<[u32; 4], SdError> {
        if !self.card_present() {
            return Err(SdError::NoCard);
        }
        let busy = data.is_some() || resp == Resp::R1b;
        let inhibit = PS_CMD_INHIBIT | if busy { PS_DAT_INHIBIT } else { 0 };
        if !poll(DATA_TIMEOUT_MS, || self.mmio.r32(PRESENT_STATE) & inhibit == 0) {
            self.recover();
            return Err(SdError::Timeout);
        }
        self.mmio.w16(NORMAL_STATUS, 0xffff);
        self.mmio.w16(ERROR_STATUS, 0xffff);
        if let Some((blocks, read)) = data {
            // 512-byte blocks; the SDMA boundary field is unused (no DMA).
            self.mmio.w16(BLOCK_SIZE, BLOCK as u16);
            self.mmio.w16(BLOCK_COUNT, blocks);
            let mut mode = TM_BLOCK_COUNT | TM_AUTO_CMD12 | TM_MULTI;
            if read {
                mode |= TM_READ;
            }
            self.mmio.w16(TRANSFER_MODE, mode);
        } else {
            self.mmio.w16(TRANSFER_MODE, 0);
        }
        self.mmio.w32(ARGUMENT, arg);
        self.mmio.w16(COMMAND, sdcard::command_register(index, resp, data.is_some()));
        self.wait_int(INT_CMD_COMPLETE, CMD_TIMEOUT_MS)?;
        let r = [self.mmio.r32(RESPONSE), self.mmio.r32(RESPONSE + 4), self.mmio.r32(RESPONSE + 8), self.mmio.r32(RESPONSE + 12)];
        if matches!(resp, Resp::R1 | Resp::R1b) && r[0] & sdcard::STATUS_ERRORS != 0 {
            if data.is_some() {
                self.recover();
            }
            return Err(SdError::Card(r[0]));
        }
        if resp == Resp::R1b {
            // Busy on DAT0 ends with Transfer Complete.
            let _ = self.wait_int(INT_TRANSFER_COMPLETE, DATA_TIMEOUT_MS);
        }
        Ok(r)
    }

    /// An application command (CMD55 first).
    fn app_command(&self, rca: u16, index: u8, arg: u32, resp: Resp) -> Result<[u32; 4], SdError> {
        self.command(cmd::APP_CMD, (rca as u32) << 16, Resp::R1, None)?;
        self.command(index, arg, resp, None)
    }

    /// Power the card up and identify it.
    fn identify(&self) -> Result<CardInfo, &'static str> {
        self.reset(RESET_ALL);
        if self.caps & CAP_3V3 == 0 {
            return Err("the controller cannot supply 3.3 V");
        }
        self.mmio.w8(POWER_CONTROL, POWER_3V3_ON);
        if !self.set_clock(400_000) {
            return Err("no clock");
        }
        sched::sleep_ms(2); // at least 74 clock cycles before the first command
        self.mmio.w8(TIMEOUT_CONTROL, 0x0e);
        self.mmio.w16(
            NORMAL_ENABLE,
            INT_CMD_COMPLETE | INT_TRANSFER_COMPLETE | INT_BUFFER_WRITE_READY | INT_BUFFER_READ_READY | INT_CARD_INSERTION | INT_CARD_REMOVAL,
        );
        self.mmio.w16(ERROR_ENABLE, 0x03ff);
        self.mmio.w16(NORMAL_SIGNAL, 0);
        self.mmio.w16(ERROR_SIGNAL, 0);

        self.command(cmd::GO_IDLE_STATE, 0, Resp::None, None).map_err(|_| "GO_IDLE_STATE failed")?;
        // A card of version 2.00 or later answers SEND_IF_COND; older ones time out.
        let v2 = match self.command(cmd::SEND_IF_COND, sdcard::IF_COND_ARG, Resp::R7, None) {
            Ok(r) if sdcard::if_cond_ok(r[0]) => true,
            Ok(_) => return Err("the card refused the 3.3 V interface condition"),
            Err(SdError::Controller(e)) if e & ERR_CMD_TIMEOUT != 0 => false,
            Err(_) => return Err("SEND_IF_COND failed"),
        };
        let mut ocr = Ocr::parse(0);
        let start = now_ns();
        while now_ns() - start < 1_000_000_000 {
            let r =
                self.app_command(0, cmd::SD_SEND_OP_COND, sdcard::op_cond_arg(v2), Resp::R3).map_err(|_| "SD_SEND_OP_COND failed (not an SD memory card?)")?;
            ocr = Ocr::parse(r[0]);
            if ocr.ready {
                break;
            }
            sched::sleep_ms(10);
        }
        if !ocr.ready {
            return Err("the card stayed busy powering up");
        }
        if !ocr.voltage_ok {
            return Err("the card does not work at 3.3 V");
        }
        let cid = self.command(cmd::ALL_SEND_CID, 0, Resp::R2, None).map_err(|_| "ALL_SEND_CID failed")?;
        let r6 = self.command(cmd::SEND_RELATIVE_ADDR, 0, Resp::R6, None).map_err(|_| "SEND_RELATIVE_ADDR failed")?;
        let rca = sdcard::rca_from_r6(r6[0]).ok_or("bad relative card address")?;
        let csd = self.command(cmd::SEND_CSD, (rca as u32) << 16, Resp::R2, None).map_err(|_| "SEND_CSD failed")?;
        let csd = Csd::parse(csd).map_err(|_| "unusable CSD register")?;
        self.command(cmd::SELECT_CARD, (rca as u32) << 16, Resp::R1b, None).map_err(|_| "SELECT_CARD failed")?;
        // 4-bit bus when the card takes it (all SD memory cards should).
        if self.app_command(rca, cmd::SET_BUS_WIDTH, 2, Resp::R1).is_ok() {
            self.mmio.w8(HOST_CONTROL, self.mmio.r8(HOST_CONTROL) | 1 << 1);
        }
        if !ocr.high_capacity {
            self.command(cmd::SET_BLOCKLEN, BLOCK as u32, Resp::R1, None).map_err(|_| "SET_BLOCKLEN failed")?;
        }
        self.set_clock(25_000_000);
        let wp_switch = self.mmio.r32(PRESENT_STATE) & PS_WRITE_ENABLED == 0;
        Ok(CardInfo {
            rca,
            high_capacity: ocr.high_capacity,
            sectors: csd.bytes / BLOCK as u64,
            read_only: wp_switch || csd.write_protected,
            product: sdcard::cid_product(cid),
        })
    }

    /// Read or write whole blocks at `lba` (at most [`MAX_BLOCKS`]).
    fn transfer(&self, card: &CardInfo, lba: u64, read: Option<&mut [u8]>, write: Option<&[u8]>) -> Result<(), SdError> {
        let len = read.as_ref().map(|b| b.len()).or(write.map(|b| b.len())).unwrap_or(0);
        let blocks = len / BLOCK;
        if blocks == 0 {
            return Ok(());
        }
        let addr = sdcard::block_address(lba, card.high_capacity).ok_or(SdError::Range)?;
        let _g = self.io.lock();
        match (read, write) {
            (Some(buf), _) => {
                self.command(cmd::READ_MULTIPLE_BLOCK, addr, Resp::R1, Some((blocks as u16, true)))?;
                for chunk in buf.as_chunks_mut::<BLOCK>().0 {
                    self.wait_int(INT_BUFFER_READ_READY, DATA_TIMEOUT_MS)?;
                    for w in chunk.as_chunks_mut::<4>().0 {
                        *w = self.mmio.r32(BUFFER).to_le_bytes();
                    }
                }
            }
            (None, Some(buf)) => {
                self.command(cmd::WRITE_MULTIPLE_BLOCK, addr, Resp::R1, Some((blocks as u16, false)))?;
                for chunk in buf.as_chunks::<BLOCK>().0 {
                    self.wait_int(INT_BUFFER_WRITE_READY, DATA_TIMEOUT_MS)?;
                    for w in chunk.as_chunks::<4>().0 {
                        self.mmio.w32(BUFFER, u32::from_le_bytes(*w));
                    }
                }
            }
            (None, None) => return Ok(()),
        }
        self.wait_int(INT_TRANSFER_COMPLETE, DATA_TIMEOUT_MS)
    }
}

/// An inserted card as a block device.
struct SdCard {
    host: &'static Host,
    name: String,
    info: CardInfo,
    gone: AtomicBool,
    errors: AtomicUsize,
}

impl SdCard {
    fn io(&self, lba: u64, read: Option<&mut [u8]>, write: Option<&[u8]>) -> Result<(), ()> {
        let len = read.as_ref().map(|b| b.len()).or(write.map(|b| b.len())).unwrap_or(0);
        if self.gone.load(Ordering::Acquire) || !block::in_range(lba, len, self.info.sectors) {
            return Err(());
        }
        if write.is_some() && self.info.read_only {
            if self.errors.fetch_add(1, Ordering::Relaxed) == 0 {
                klog!("{}: the card is write-protected", self.name);
            }
            return Err(());
        }
        let step = MAX_BLOCKS * BLOCK;
        let r = match (read, write) {
            (Some(buf), _) => {
                buf.chunks_mut(step).enumerate().try_for_each(|(i, c)| self.host.transfer(&self.info, lba + (i * MAX_BLOCKS) as u64, Some(c), None))
            }
            (None, Some(buf)) => {
                buf.chunks(step).enumerate().try_for_each(|(i, c)| self.host.transfer(&self.info, lba + (i * MAX_BLOCKS) as u64, None, Some(c)))
            }
            (None, None) => Ok(()),
        };
        if let Err(e) = r {
            let n = self.errors.fetch_add(1, Ordering::Relaxed) + 1;
            if e != SdError::NoCard && (n <= 3 || n.is_power_of_two()) {
                klog!("{}: {} at {} failed: {:?}", self.name, if len > 0 && write.is_some() { "write" } else { "read" }, lba, e);
            }
            return Err(());
        }
        Ok(())
    }
}

impl BlockDevice for SdCard {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn sectors(&self) -> u64 {
        self.info.sectors
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        self.io(lba, Some(buf), None)
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        self.io(lba, None, Some(buf))
    }
    fn removable(&self) -> bool {
        true
    }
    fn model(&self) -> String {
        String::from(core::str::from_utf8(&self.info.product).unwrap_or("").trim())
    }
}

static CONTROLLERS: AtomicUsize = AtomicUsize::new(0);
static CARDS: AtomicUsize = AtomicUsize::new(0);

impl Host {
    /// Watch the slot: identify and register inserted cards, unregister
    /// removed ones.
    fn run(&'static self) {
        let mut card: Option<Arc<SdCard>> = None;
        let mut failed = false;
        let mut first = true;
        loop {
            // Acknowledge card insertion and removal: a controller may hold
            // back reporting the next insertion until a removal is seen.
            let st = self.mmio.r16(NORMAL_STATUS) & (INT_CARD_INSERTION | INT_CARD_REMOVAL);
            if st != 0 {
                self.mmio.w16(NORMAL_STATUS, st);
            }
            let present = self.card_present();
            match (&card, present) {
                (None, true) if !failed => {
                    // Let the card settle in the slot.
                    sched::sleep_ms(50);
                    let r = {
                        let _g = self.io.lock();
                        self.identify()
                    };
                    match r {
                        Ok(info) => {
                            let name = alloc::format!("sd{}", CARDS.fetch_add(1, Ordering::Relaxed));
                            klog!(
                                "{}: {}: '{}' {} MiB, {}{}, RCA {:#06x}",
                                self.name,
                                name,
                                core::str::from_utf8(&info.product).unwrap_or("?").trim(),
                                info.sectors / 2048,
                                if info.high_capacity { "high capacity (block addressed)" } else { "standard capacity (byte addressed)" },
                                if info.read_only { ", write-protected" } else { "" },
                                info.rca
                            );
                            let c = Arc::new(SdCard { host: self, name, info, gone: AtomicBool::new(false), errors: AtomicUsize::new(0) });
                            block::register(c.clone());
                            card = Some(c);
                        }
                        Err(e) => {
                            klog!("{}: card not usable: {}", self.name, e);
                            self.power_off();
                            failed = true;
                        }
                    }
                }
                (Some(c), false) => {
                    c.gone.store(true, Ordering::Release);
                    klog!("{}: card {} removed", self.name, c.name);
                    // Wait for a request in progress (it fails at once now).
                    drop(self.io.lock());
                    crate::fs::fat::disk_removed(&c.name);
                    block::unregister(&c.name);
                    self.power_off();
                    card = None;
                }
                (None, false) => {
                    if first {
                        klog!("{}: no card inserted", self.name);
                    }
                    failed = false;
                }
                _ => {}
            }
            first = false;
            sched::sleep_ms(POLL_MS);
        }
    }
}

fn start(pci: PciDevice) {
    let name = alloc::format!("sdhci{}", CONTROLLERS.fetch_add(1, Ordering::Relaxed));
    pci.enable(false);
    let Some(base) = pci.map_bar(0) else {
        klog!("{}: no memory BAR", name);
        return;
    };
    let mmio = Mmio(base);
    let version = (mmio.r16(HOST_VERSION) & 0xff) as u8;
    let caps = mmio.r32(CAPABILITIES);
    // Base clock in MHz: bits 13:8 before version 3.00, 15:8 from it.
    let mhz = if version >= 2 { (caps >> 8) & 0xff } else { (caps >> 8) & 0x3f };
    let base_hz = if mhz == 0 { 50_000_000 } else { mhz * 1_000_000 };
    klog!(
        "{}: {:02x}:{:02x}.{} {:04x}:{:04x} SD host controller {}.00, base clock {} MHz, programmed I/O",
        name,
        pci.bus,
        pci.dev,
        pci.func,
        pci.vendor,
        pci.device,
        version + 1,
        base_hz / 1_000_000
    );
    let host: &'static Host = alloc::boxed::Box::leak(alloc::boxed::Box::new(Host { name, mmio, version, base_hz, caps, io: Mutex::new(()) }));
    host.reset(RESET_ALL);
    sched::spawn_kernel("sdhci", move || host.run());
}

/// Find SD host controllers (class 08.05; interface 00 or 01, the standard
/// register set without or with DMA; 02 is vendor-specific).
pub fn probe_all() {
    for d in pci::find(|d| d.class == 0x08 && d.subclass == 0x05 && d.prog_if <= 1) {
        start(d);
    }
}
