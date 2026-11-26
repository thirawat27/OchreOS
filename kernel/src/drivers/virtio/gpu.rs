//! virtio-gpu 2D display driver.
//!
//! The device is driven through two virtqueues: the control queue (resource
//! management, transfers, scan-out) and the cursor queue (hardware cursor).
//!
//! # Scan-out strategy
//!
//! A single host resource (B8G8R8X8, 32 bpp) is bound to scan-out 0. Its guest
//! backing is a set of individually allocated 4 KiB frames mapped contiguously
//! in kernel virtual memory and handed to the device as a scatter-gather list
//! (adjacent frames are coalesced). Each frame of the window server:
//!
//! 1. `present()` dithers every damaged rectangle from the 64-bit back buffer
//!    into the backing and queues a `TRANSFER_TO_HOST_2D` for it (no wait);
//! 2. `flush()` queues one `RESOURCE_FLUSH` for the union of the frame's
//!    rectangles, kicks the queue once and sleeps on the interrupt until every
//!    command of the batch has completed.
//!
//! We do not page-flip between two resources: with a 2D device the host only
//! shows a resource's content on `RESOURCE_FLUSH`, which is processed after the
//! transfers of the same batch, so a frame never appears half-updated. Two
//! resources would double the memory and require copying the damage of the
//! previous frame into the other buffer, for no visible gain under QEMU.
//!
//! The hardware cursor is a 64x64 B8G8R8A8 resource updated with
//! `UPDATE_CURSOR` and positioned with `MOVE_CURSOR` (fire-and-forget).
//!
//! Errors never panic: a failed probe leaves the firmware framebuffer in use,
//! and a device that stops answering at runtime is marked broken and ignored.

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::{DmaBuf, IrqSignal, Transport, Virtqueue, dma_barrier};
use crate::drivers::pci::PciDevice;
use crate::mm::paging::flags;
use crate::mm::{PAGE_SIZE, frame, kvm};
use crate::sync::SpinLock;
use crate::wm::display::{Display, convert_row};
use abi::Rect;
use gfx::Px;

// Commands and responses (virtio spec 5.7.6).
const CMD_GET_DISPLAY_INFO: u32 = 0x0100;
const CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
const CMD_RESOURCE_UNREF: u32 = 0x0102;
const CMD_SET_SCANOUT: u32 = 0x0103;
const CMD_RESOURCE_FLUSH: u32 = 0x0104;
const CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
const CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const CMD_RESOURCE_DETACH_BACKING: u32 = 0x0107;
const CMD_UPDATE_CURSOR: u32 = 0x0300;
const CMD_MOVE_CURSOR: u32 = 0x0301;
const RESP_OK_NODATA: u32 = 0x1100;
const RESP_OK_DISPLAY_INFO: u32 = 0x1101;

const FORMAT_B8G8R8A8: u32 = 1;
const FORMAT_B8G8R8X8: u32 = 2;

const EVENT_DISPLAY: u32 = 1;
const MAX_SCANOUTS: usize = 16;

/// Size of the control header (`struct virtio_gpu_ctrl_hdr`).
const HDR: usize = 24;
/// Command slots for batched per-frame commands: request at 0, response at `RESP_OFF`.
const SLOT: usize = 128;
const RESP_OFF: usize = 96;
const MAX_SLOTS: usize = 32;
const CURSOR_SLOTS: usize = 16;
const CURSOR_SLOT: usize = 64;
const CURSOR_DIM: u32 = 64;

const SCANOUT: u32 = 0;
/// 16:9, and small enough for a QEMU window on a 1080p host.
const DEFAULT_MODE: (u32, u32) = (1600, 900);
/// Modes accepted from the host (same limits as `wm::set_resolution`).
const W_RANGE: core::ops::RangeInclusive<u32> = 640..=2560;
const H_RANGE: core::ops::RangeInclusive<u32> = 480..=1600;

/// Device found by the probe, waiting for the window server to take it.
static PENDING: SpinLock<Option<Box<VirtioGpu>>> = SpinLock::named("virtio-gpu", None);

/// Take the probed virtio-gpu (if any) as the window server's display.
pub fn take_display() -> Option<Box<dyn Display>> {
    PENDING.lock().take().map(|g| g as Box<dyn Display>)
}

/// Control header: type, flags, fence id (2 words), ctx id, ring idx + padding.
fn hdr(ty: u32) -> [u32; 6] {
    [ty, 0, 0, 0, 0, 0]
}

/// Guest memory backing a resource: frames mapped contiguously in kernel space.
struct Backing {
    frames: Vec<usize>,
    va: usize,
}

impl Backing {
    fn new(bytes: usize) -> Option<Backing> {
        let n = bytes.div_ceil(PAGE_SIZE).max(1);
        let mut frames = Vec::new();
        if frames.try_reserve_exact(n).is_err() {
            return None;
        }
        for _ in 0..n {
            match frame::alloc_zeroed() {
                Some(f) => frames.push(f),
                None => {
                    frames.into_iter().for_each(frame::free);
                    return None;
                }
            }
        }
        match kvm::map_frames(&frames, flags::WRITE) {
            Some(va) => Some(Backing { frames, va }),
            None => {
                frames.into_iter().for_each(frame::free);
                None
            }
        }
    }

    /// Scatter-gather list (physical address, length) with adjacent frames merged.
    fn entries(&self) -> Vec<(usize, usize)> {
        let mut v: Vec<(usize, usize)> = Vec::new();
        for &f in &self.frames {
            match v.last_mut() {
                Some((pa, len)) if *pa + *len == f => *len += PAGE_SIZE,
                _ => v.push((f, PAGE_SIZE)),
            }
        }
        v
    }
}

impl Drop for Backing {
    fn drop(&mut self) {
        kvm::unmap_frames(self.va, self.frames.len());
        for &f in &self.frames {
            frame::free(f);
        }
    }
}

/// A 2D host resource with its guest backing.
struct Surface {
    id: u32,
    w: u32,
    h: u32,
    mem: Backing,
}

pub struct VirtioGpu {
    t: Transport,
    ctrlq: Virtqueue,
    cursorq: Option<Virtqueue>,
    sig: &'static IrqSignal,
    has_irq: bool,
    /// Slots for batched control commands.
    slots: DmaBuf,
    nslots: usize,
    /// Slots filled (and queued) since the last wait.
    queued: usize,
    /// Control commands submitted but not yet completed.
    inflight: usize,
    fb: Option<Surface>,
    next_id: u32,
    /// Union of the rectangles presented in the current frame.
    damage: Option<Rect>,
    cursor: Option<Surface>,
    cslots: DmaBuf,
    cnext: usize,
    cinflight: usize,
    hot: (u32, u32),
    broken: bool,
    errors: u32,
}

// The device is owned by the window server; the interrupt handler only
// touches the shared `IrqSignal`.
unsafe impl Send for VirtioGpu {}

impl VirtioGpu {
    // ---- control queue plumbing --------------------------------------------------

    /// Wait until every submitted control command has completed and check
    /// the responses of the batched slots.
    fn wait_ctrl(&mut self) -> bool {
        if self.broken {
            return false;
        }
        while self.inflight > 0 {
            let q = &self.ctrlq;
            if !self.sig.wait(self.has_irq, 2000, || q.has_used()) {
                klog!("gpu: virtio-gpu stopped responding, display disabled");
                self.broken = true;
                return false;
            }
            while self.ctrlq.pop_used().is_some() {
                self.inflight -= 1;
            }
        }
        for i in 0..self.queued {
            let (req, resp) = unsafe { (self.slots.ptr::<u32>(i * SLOT).read_volatile(), self.slots.ptr::<u32>(i * SLOT + RESP_OFF).read_volatile()) };
            if resp != RESP_OK_NODATA {
                self.error(req, resp);
            }
        }
        self.queued = 0;
        true
    }

    fn error(&mut self, req: u32, resp: u32) {
        self.errors += 1;
        if self.errors <= 8 {
            klog!("gpu: command {:#x} failed with {:#x}", req, resp);
        }
    }

    /// Queue a small command (at most `RESP_OFF` bytes) without waiting.
    /// The queue is kicked only when it must be drained or by `submit`.
    fn queue(&mut self, words: &[u32]) -> bool {
        if self.broken {
            return false;
        }
        if self.queued == self.nslots {
            self.ctrlq.kick();
            if !self.wait_ctrl() {
                return false;
            }
        }
        let off = self.queued * SLOT;
        unsafe {
            let p = self.slots.ptr::<u32>(off);
            for (i, &w) in words.iter().enumerate() {
                p.add(i).write_volatile(w);
            }
            self.slots.ptr::<u32>(off + RESP_OFF).write_volatile(0);
        }
        let pa = self.slots.pa + off;
        if self.ctrlq.add(&[(pa, words.len() * 4, false), (pa + RESP_OFF, HDR, true)]).is_none() {
            klog!("gpu: control queue full");
            self.broken = true;
            return false;
        }
        self.queued += 1;
        self.inflight += 1;
        true
    }

    /// Kick the control queue and wait for everything queued so far.
    fn submit(&mut self) -> bool {
        if self.inflight > 0 {
            self.ctrlq.kick();
        }
        self.wait_ctrl()
    }

    /// Run one command synchronously, with request and response in a
    /// dedicated buffer (for large requests or responses). Returns the
    /// response as little-endian words.
    fn exec(&mut self, words: &[u32], extra: &[u32], resp_len: usize) -> Option<Vec<u32>> {
        if !self.submit() {
            return None;
        }
        let req_len = (words.len() + extra.len()) * 4;
        let resp_off = req_len.next_multiple_of(64);
        let buf = DmaBuf::new(resp_off + resp_len)?;
        unsafe {
            let p = buf.ptr::<u32>(0);
            for (i, &w) in words.iter().chain(extra).enumerate() {
                p.add(i).write_volatile(w);
            }
        }
        self.ctrlq.add(&[(buf.pa, req_len, false), (buf.pa + resp_off, resp_len, true)])?;
        self.inflight += 1;
        self.ctrlq.kick();
        if !self.wait_ctrl() {
            // The device may still own the buffer: leak it rather than reuse it.
            core::mem::forget(buf);
            return None;
        }
        Some((0..resp_len / 4).map(|i| unsafe { buf.ptr::<u32>(resp_off + i * 4).read_volatile() }).collect())
    }

    /// Run a command whose only answer is OK_NODATA.
    fn exec_ok(&mut self, words: &[u32], extra: &[u32]) -> bool {
        let Some(r) = self.exec(words, extra, HDR) else { return false };
        if r[0] != RESP_OK_NODATA {
            self.error(words[0], r[0]);
            return false;
        }
        true
    }

    // ---- resources ---------------------------------------------------------------

    /// Scan-out 0's preferred mode from GET_DISPLAY_INFO, if usable.
    fn display_info(&mut self) -> Option<(u32, u32)> {
        let r = self.exec(&hdr(CMD_GET_DISPLAY_INFO), &[], HDR + MAX_SCANOUTS * 24)?;
        let w = |i: usize| r[i];
        if w(0) != RESP_OK_DISPLAY_INFO {
            self.error(CMD_GET_DISPLAY_INFO, w(0));
            return None;
        }
        // pmodes[0] = { rect { x, y, width, height }, enabled, flags } after the header.
        let base = HDR / 4 + SCANOUT as usize * 6;
        let (width, height, enabled) = (w(base + 2), w(base + 3), w(base + 4));
        (enabled != 0 && W_RANGE.contains(&width) && H_RANGE.contains(&height)).then_some((width, height))
    }

    /// Create a 2D resource with fresh backing attached.
    fn create_surface(&mut self, w: u32, h: u32, format: u32) -> Option<Surface> {
        let id = self.next_id;
        self.next_id += 1;
        let mem = Backing::new(w as usize * h as usize * 4)?;
        let mut create = [0u32; 10];
        create[..6].copy_from_slice(&hdr(CMD_RESOURCE_CREATE_2D));
        create[6..].copy_from_slice(&[id, format, w, h]);
        if !self.exec_ok(&create, &[]) {
            return None;
        }
        let ents = mem.entries();
        let mut attach = [0u32; 8];
        attach[..6].copy_from_slice(&hdr(CMD_RESOURCE_ATTACH_BACKING));
        attach[6..].copy_from_slice(&[id, ents.len() as u32]);
        let list: Vec<u32> = ents.iter().flat_map(|&(pa, len)| [pa as u32, (pa as u64 >> 32) as u32, len as u32, 0]).collect();
        let surf = Surface { id, w, h, mem };
        if !self.exec_ok(&attach, &list) {
            self.destroy_surface(surf, false);
            return None;
        }
        Some(surf)
    }

    /// Detach the backing, release the host resource and free the frames.
    fn destroy_surface(&mut self, s: Surface, attached: bool) {
        if attached {
            let mut detach = [0u32; 8];
            detach[..6].copy_from_slice(&hdr(CMD_RESOURCE_DETACH_BACKING));
            detach[6] = s.id;
            self.exec_ok(&detach, &[]);
        }
        let mut unref = [0u32; 8];
        unref[..6].copy_from_slice(&hdr(CMD_RESOURCE_UNREF));
        unref[6] = s.id;
        self.exec_ok(&unref, &[]);
        if self.broken {
            // The device may still DMA into the backing: never reuse it.
            core::mem::forget(s.mem);
        }
    }

    fn set_scanout(&mut self, id: u32, w: u32, h: u32) -> bool {
        let mut c = [0u32; 12];
        c[..6].copy_from_slice(&hdr(CMD_SET_SCANOUT));
        c[6..].copy_from_slice(&[0, 0, w, h, SCANOUT, id]);
        self.exec_ok(&c, &[])
    }

    fn transfer_cmd(id: u32, stride: u32, r: Rect) -> [u32; 14] {
        let off = r.y as u64 * stride as u64 + r.x as u64 * 4;
        let mut c = [0u32; 14];
        c[..6].copy_from_slice(&hdr(CMD_TRANSFER_TO_HOST_2D));
        c[6..].copy_from_slice(&[r.x as u32, r.y as u32, r.w as u32, r.h as u32, off as u32, (off >> 32) as u32, id, 0]);
        c
    }

    fn flush_cmd(id: u32, r: Rect) -> [u32; 12] {
        let mut c = [0u32; 12];
        c[..6].copy_from_slice(&hdr(CMD_RESOURCE_FLUSH));
        c[6..].copy_from_slice(&[r.x as u32, r.y as u32, r.w as u32, r.h as u32, id, 0]);
        c
    }

    /// Create a scan-out surface of `w`x`h`, show it and drop the old one.
    fn switch_mode(&mut self, w: u32, h: u32) -> bool {
        let Some(s) = self.create_surface(w, h, FORMAT_B8G8R8X8) else {
            klog!("gpu: cannot create a {}x{} surface", w, h);
            return false;
        };
        if !self.set_scanout(s.id, w, h) {
            self.destroy_surface(s, true);
            return false;
        }
        // Show the (black) new surface right away; the compositor repaints it.
        self.queue(&Self::flush_cmd(s.id, Rect::new(0, 0, w as i32, h as i32)));
        self.submit();
        if let Some(old) = self.fb.replace(s) {
            self.destroy_surface(old, true);
        }
        self.damage = None;
        true
    }

    // ---- cursor queue ------------------------------------------------------------

    /// Send a cursor command (fire-and-forget; slots are recycled in order).
    fn cursor_cmd(&mut self, ty: u32, x: i32, y: i32, id: u32) {
        let Some(q) = self.cursorq.as_mut() else { return };
        while q.pop_used().is_some() {
            self.cinflight -= 1;
        }
        if self.cinflight == CURSOR_SLOTS {
            let q2 = &*q;
            if !self.sig.wait(self.has_irq, 100, || q2.has_used()) {
                return; // drop this update; the next one will catch up
            }
            while q.pop_used().is_some() {
                self.cinflight -= 1;
            }
        }
        let mut c = [0u32; 14];
        c[..6].copy_from_slice(&hdr(ty));
        c[6..].copy_from_slice(&[SCANOUT, x.max(0) as u32, y.max(0) as u32, 0, id, self.hot.0, self.hot.1, 0]);
        let off = (self.cnext % CURSOR_SLOTS) * CURSOR_SLOT;
        unsafe {
            let p = self.cslots.ptr::<u32>(off);
            for (i, &w) in c.iter().enumerate() {
                p.add(i).write_volatile(w);
            }
        }
        if q.add(&[(self.cslots.pa + off, c.len() * 4, false)]).is_some() {
            self.cnext += 1;
            self.cinflight += 1;
            q.kick();
        }
    }

    /// The host changed the display configuration (e.g. a resized window):
    /// follow its preferred mode through the window server.
    fn check_events(&mut self) {
        let events = unsafe { (self.t.device_cfg as *const u32).read_volatile() };
        if events & EVENT_DISPLAY == 0 {
            return;
        }
        unsafe { ((self.t.device_cfg + 4) as *mut u32).write_volatile(EVENT_DISPLAY) };
        let Some((w, h)) = self.display_info() else { return };
        if self.fb.as_ref().is_some_and(|s| (s.w, s.h) != (w, h)) {
            klog!("gpu: host display changed to {}x{}", w, h);
            // We are called with the window server locked: resize from a thread.
            crate::sched::spawn_kernel("gpu-mode", move || {
                let _ = crate::config::set(abi::config::RESOLUTION, ((w as i64) << 16) | h as i64);
            });
        }
    }
}

impl Drop for VirtioGpu {
    /// Reset the device first so it stops using the queues and backings
    /// that are freed with the rest of the fields.
    fn drop(&mut self) {
        self.t.set_status(0);
    }
}

impl Display for VirtioGpu {
    fn size(&self) -> (u32, u32) {
        self.fb.as_ref().map(|s| (s.w, s.h)).unwrap_or(DEFAULT_MODE)
    }

    fn present(&mut self, back: &[Px], stride: usize, r: Rect) {
        if self.broken {
            return;
        }
        let Some(s) = self.fb.as_ref() else { return };
        let (id, w, h, va) = (s.id, s.w, s.h, s.mem.va);
        let r = r.intersect(&Rect::new(0, 0, w as i32, h as i32));
        if r.is_empty() || back.len() < r.bottom() as usize * stride {
            return;
        }
        let dst = va as *mut u32;
        for y in r.y as usize..r.bottom() as usize {
            let src = &back[y * stride + r.x as usize..y * stride + r.right() as usize];
            convert_row(src, unsafe { dst.add(y * w as usize + r.x as usize) }, r.x as usize, y, (16, 8, 0));
        }
        dma_barrier();
        self.queue(&Self::transfer_cmd(id, w * 4, r));
        self.damage = Some(self.damage.map_or(r, |d| d.union(&r)));
    }

    fn flush(&mut self) {
        if self.broken {
            return;
        }
        if let (Some(d), Some(s)) = (self.damage.take(), self.fb.as_ref()) {
            let id = s.id;
            self.queue(&Self::flush_cmd(id, d));
        }
        self.submit();
        self.check_events();
    }

    fn set_cursor(&mut self, img: &[u32], hot: (u32, u32)) -> bool {
        if self.broken || self.cursorq.is_none() || img.len() < 32 * 32 {
            return false;
        }
        if self.cursor.is_none() {
            self.cursor = self.create_surface(CURSOR_DIM, CURSOR_DIM, FORMAT_B8G8R8A8);
        }
        let Some(c) = self.cursor.as_ref() else { return false };
        let (id, va) = (c.id, c.mem.va);
        // B8G8R8A8 in memory is 0xAARRGGBB as a little-endian word, the same as `img`.
        let dst = va as *mut u32;
        for y in 0..CURSOR_DIM as usize {
            for x in 0..CURSOR_DIM as usize {
                let v = if x < 32 && y < 32 { img[y * 32 + x] } else { 0 };
                unsafe { dst.add(y * CURSOR_DIM as usize + x).write_volatile(v) };
            }
        }
        dma_barrier();
        let full = Rect::new(0, 0, CURSOR_DIM as i32, CURSOR_DIM as i32);
        if !self.exec_ok(&Self::transfer_cmd(id, CURSOR_DIM * 4, full), &[]) {
            return false;
        }
        self.hot = (hot.0.min(CURSOR_DIM - 1), hot.1.min(CURSOR_DIM - 1));
        self.cursor_cmd(CMD_UPDATE_CURSOR, 0, 0, id);
        true
    }

    fn move_cursor(&mut self, x: i32, y: i32) {
        if !self.broken {
            self.cursor_cmd(CMD_MOVE_CURSOR, x, y, 0);
        }
    }

    fn set_mode(&mut self, w: u32, h: u32) -> bool {
        if self.broken || !W_RANGE.contains(&w) || !H_RANGE.contains(&h) {
            return false;
        }
        if self.fb.as_ref().is_some_and(|s| (s.w, s.h) == (w, h)) {
            return true;
        }
        let ok = self.switch_mode(w, h);
        if ok {
            klog!("gpu: virtio-gpu {}x{}", w, h);
        }
        ok
    }

    fn name(&self) -> &'static str {
        "virtio-gpu"
    }
}

/// Initialise the device; on success it is kept for the window server
/// (see `take_display`). On any failure the firmware framebuffer stays.
pub fn probe(pci: PciDevice) {
    let Some(mut t) = Transport::new(pci) else { return };
    if t.begin_init(0).is_none() {
        return;
    }
    let sig = IrqSignal::new();
    let has_irq = t.bind_signal(sig);
    let Some(ctrlq) = t.setup_queue(0, 64) else {
        klog!("gpu: virtio-gpu has no control queue");
        return;
    };
    let cursorq = t.setup_queue(1, CURSOR_SLOTS as u16);
    let (Some(slots), Some(cslots)) = (DmaBuf::new(MAX_SLOTS * SLOT), DmaBuf::new(CURSOR_SLOTS * CURSOR_SLOT)) else { return };
    t.finish_init();
    let nslots = MAX_SLOTS.min(ctrlq.size as usize / 2);
    let mut g = Box::new(VirtioGpu {
        t,
        ctrlq,
        cursorq,
        sig,
        has_irq,
        slots,
        nslots,
        queued: 0,
        inflight: 0,
        fb: None,
        next_id: 1,
        damage: None,
        cursor: None,
        cslots,
        cnext: 0,
        cinflight: 0,
        hot: (0, 0),
        broken: false,
        errors: 0,
    });
    let (w, h) = g.display_info().unwrap_or(DEFAULT_MODE);
    if !g.switch_mode(w, h) {
        klog!("gpu: virtio-gpu initialisation failed, keeping the firmware framebuffer");
        return; // dropping `g` resets the device
    }
    klog!("gpu: virtio-gpu {}x{} ({}, cursor {})", w, h, if has_irq { "irq" } else { "polled" }, if g.cursorq.is_some() { "hw" } else { "sw" });
    *PENDING.lock() = Some(g);
}
