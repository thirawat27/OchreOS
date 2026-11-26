//! virtio-sound (device type 25): PCM playback on one output stream.
//!
//! Queues: 0 = control, 1 = events, 2 = tx (playback), 3 = rx (unused).
//! At probe the driver reads the device configuration (jacks, streams,
//! channel maps), asks for the PCM stream capabilities with
//! `VIRTIO_SND_R_PCM_INFO` and picks the first output stream that can do
//! signed 16-bit samples (48 kHz stereo when possible). Playback is
//! `SET_PARAMS` + `PREPARE`, then period buffers on the tx queue, and
//! `START` once the first periods are queued. Each tx request is a chain of
//! the 4-byte `virtio_snd_pcm_xfer` header, the samples and the 8-byte
//! device-written `virtio_snd_pcm_status`; the device completes a request
//! once it has consumed the samples, which paces the mixer.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use super::{DmaBuf, IrqSignal, Transport, Virtqueue};
use crate::audio::{Driver, Format};
use crate::drivers::pci::PciDevice;

// Request codes and status values (virtio 1.2, 5.14.6).
const R_PCM_INFO: u32 = 0x0100;
const R_PCM_SET_PARAMS: u32 = 0x0101;
const R_PCM_PREPARE: u32 = 0x0102;
const R_PCM_RELEASE: u32 = 0x0103;
const R_PCM_START: u32 = 0x0104;
const R_PCM_STOP: u32 = 0x0105;
const S_OK: u32 = 0x8000;
const EVT_PCM_XRUN: u32 = 0x1101;

const DIR_OUTPUT: u8 = 0;
const FMT_S16: u8 = 5;
/// Rate codes are bit positions in `virtio_snd_pcm_info::rates`.
const RATES: [u32; 14] = [5512, 8000, 11025, 16000, 22050, 32000, 44100, 48000, 64000, 88200, 96000, 176400, 192000, 384000];
const PCM_INFO_SIZE: usize = 32;
const MAX_STREAMS: usize = 32;

/// Periods in flight on the tx queue (each `PERIOD_MS` long).
const NPERIODS: usize = 4;
const PERIOD_MS: u32 = 10;
/// Per-period slot layout in `tx_bufs`: header, status, samples.
const SLOT_HDR: usize = 0;
const SLOT_STATUS: usize = 16;
const SLOT_DATA: usize = 64;
const NEVENTS: usize = 8;

/// Control queue buffer: request at 0, response at `CTRL_RESP`.
const CTRL_RESP: usize = 2048;

struct VirtioSound {
    _t: Transport,
    ctrl: Virtqueue,
    ctrl_buf: DmaBuf,
    tx: Virtqueue,
    tx_bufs: DmaBuf,
    slot_size: usize,
    events: Option<(Virtqueue, DmaBuf)>,
    sig: &'static IrqSignal,
    has_irq: bool,
    stream: u32,
    format: Format,
    rate_code: u8,
    period_frames: usize,
    /// Free period slots.
    free: Vec<usize>,
    /// Requests on the tx queue: (descriptor head, slot).
    inflight: Vec<(u16, usize)>,
    /// Periods queued since `start`; START is sent once the queue is primed.
    queued: usize,
    started: bool,
    errors: u64,
}

unsafe impl Send for VirtioSound {}

static XRUNS: AtomicU64 = AtomicU64::new(0);

impl VirtioSound {
    fn period_bytes(&self) -> usize {
        self.period_frames * self.format.channels as usize * 2
    }

    /// Send a control request and wait for the reply. `resp_len` includes
    /// the 4-byte status header. Returns the device status.
    fn control(&mut self, req: &[u8], resp_len: usize) -> Result<(), u32> {
        let buf = self.ctrl_buf.as_mut_slice();
        buf[..req.len()].copy_from_slice(req);
        buf[CTRL_RESP..CTRL_RESP + resp_len].fill(0);
        let pa = self.ctrl_buf.pa;
        if self.ctrl.add(&[(pa, req.len(), false), (pa + CTRL_RESP, resp_len, true)]).is_none() {
            return Err(0);
        }
        self.ctrl.kick();
        let q = &self.ctrl;
        if !self.sig.wait(self.has_irq, 1000, || q.has_used()) {
            klog!("virtio-sound: control request {:#x} timed out", u32::from_le_bytes(req[..4].try_into().unwrap()));
            return Err(0);
        }
        while self.ctrl.pop_used().is_some() {}
        let st = u32::from_le_bytes(self.ctrl_buf.as_slice()[CTRL_RESP..CTRL_RESP + 4].try_into().unwrap());
        if st == S_OK { Ok(()) } else { Err(st) }
    }

    /// A `virtio_snd_pcm_hdr` request (code + stream id) without payload.
    fn pcm_simple(&mut self, code: u32) -> Result<(), u32> {
        let mut r = [0u8; 8];
        r[..4].copy_from_slice(&code.to_le_bytes());
        r[4..].copy_from_slice(&self.stream.to_le_bytes());
        self.control(&r, 4)
    }

    fn set_params(&mut self) -> Result<(), u32> {
        let period = self.period_bytes() as u32;
        let mut r = [0u8; 24];
        r[0..4].copy_from_slice(&R_PCM_SET_PARAMS.to_le_bytes());
        r[4..8].copy_from_slice(&self.stream.to_le_bytes());
        r[8..12].copy_from_slice(&(period * NPERIODS as u32).to_le_bytes()); // buffer_bytes
        r[12..16].copy_from_slice(&period.to_le_bytes()); // period_bytes
        // features = 0
        r[20] = self.format.channels as u8;
        r[21] = FMT_S16;
        r[22] = self.rate_code;
        self.control(&r, 4)
    }

    /// Collect completed tx requests and recycle event buffers.
    fn reap(&mut self) {
        while let Some((head, _)) = self.tx.pop_used() {
            if let Some(i) = self.inflight.iter().position(|&(h, _)| h == head) {
                let (_, slot) = self.inflight.swap_remove(i);
                let st = unsafe { self.tx_bufs.ptr::<u32>(slot * self.slot_size + SLOT_STATUS).read_volatile() };
                if st != S_OK {
                    self.errors += 1;
                    if self.errors <= 3 {
                        klog!("virtio-sound: tx status {:#x}", st);
                    }
                }
                self.free.push(slot);
            }
        }
        if let Some((q, bufs)) = self.events.as_mut() {
            let mut n = 0;
            while let Some((id, _)) = q.pop_used() {
                let off = id as usize % NEVENTS * 8;
                let code = unsafe { bufs.ptr::<u32>(off).read_volatile() };
                if code == EVT_PCM_XRUN {
                    XRUNS.fetch_add(1, Ordering::Relaxed);
                }
                q.add(&[(bufs.pa + off, 8, true)]);
                n += 1;
            }
            if n > 0 {
                q.kick();
            }
        }
    }

    /// Wait (bounded) for the device to hand back every tx request.
    fn drain(&mut self, timeout_ms: u64) {
        let deadline = crate::hal::now_ns() + timeout_ms * 1_000_000;
        while !self.inflight.is_empty() && crate::hal::now_ns() < deadline {
            let tx = &self.tx;
            self.sig.wait(self.has_irq, 20, || tx.has_used());
            self.reap();
        }
    }
}

impl Driver for VirtioSound {
    fn name(&self) -> &'static str {
        "virtio-sound"
    }
    fn format(&self) -> Format {
        self.format
    }
    fn period_frames(&self) -> usize {
        self.period_frames
    }

    fn start(&mut self) -> Result<(), ()> {
        self.reap();
        self.set_params().map_err(|st| klog!("virtio-sound: SET_PARAMS failed ({:#x})", st))?;
        self.pcm_simple(R_PCM_PREPARE).map_err(|st| klog!("virtio-sound: PREPARE failed ({:#x})", st))?;
        self.queued = 0;
        self.started = false;
        Ok(())
    }

    fn stop(&mut self) {
        // Let queued periods play out (they end in silence), then stop.
        if self.started {
            self.drain(NPERIODS as u64 * PERIOD_MS as u64 * 4);
            let _ = self.pcm_simple(R_PCM_STOP);
        }
        let _ = self.pcm_simple(R_PCM_RELEASE);
        self.drain(100);
        if !self.inflight.is_empty() {
            // The device kept some buffers; reuse the slots anyway.
            klog!("virtio-sound: {} tx buffers not returned", self.inflight.len());
            for (_, slot) in self.inflight.drain(..) {
                self.free.push(slot);
            }
        }
        self.started = false;
    }

    fn wait_ready(&mut self, timeout_ms: u64) -> usize {
        self.reap();
        if self.free.is_empty() {
            let tx = &self.tx;
            self.sig.wait(self.has_irq, timeout_ms, || tx.has_used());
            self.reap();
        }
        self.free.len()
    }

    fn submit(&mut self, samples: &[i16]) -> Result<(), ()> {
        let slot = self.free.pop().ok_or(())?;
        let base = slot * self.slot_size;
        let n = (samples.len() * 2).min(self.period_bytes());
        unsafe {
            self.tx_bufs.ptr::<u32>(base + SLOT_HDR).write_volatile(self.stream);
            self.tx_bufs.ptr::<u32>(base + SLOT_STATUS).write_volatile(0);
            core::ptr::copy_nonoverlapping(samples.as_ptr() as *const u8, self.tx_bufs.ptr::<u8>(base + SLOT_DATA), n);
        }
        let pa = self.tx_bufs.pa + base;
        let Some(head) = self.tx.add(&[(pa + SLOT_HDR, 4, false), (pa + SLOT_DATA, n, false), (pa + SLOT_STATUS, 8, true)])
        else {
            self.free.push(slot);
            return Err(());
        };
        self.inflight.push((head, slot));
        self.tx.kick();
        self.queued += 1;
        if !self.started && self.queued >= NPERIODS {
            self.pcm_simple(R_PCM_START).map_err(|st| klog!("virtio-sound: START failed ({:#x})", st))?;
            self.started = true;
        }
        Ok(())
    }
}

/// One entry of the `PCM_INFO` reply.
struct PcmInfo {
    formats: u64,
    rates: u64,
    direction: u8,
    ch_min: u8,
    ch_max: u8,
}

fn parse_info(b: &[u8]) -> PcmInfo {
    PcmInfo {
        formats: u64::from_le_bytes(b[8..16].try_into().unwrap()),
        rates: u64::from_le_bytes(b[16..24].try_into().unwrap()),
        direction: b[24],
        ch_min: b[25],
        ch_max: b[26],
    }
}

/// Preferred rate: 48 kHz, then 44.1 kHz, then the highest supported.
fn pick_rate(rates: u64) -> Option<u8> {
    for want in [7u8, 6] {
        if rates & (1 << want) != 0 {
            return Some(want);
        }
    }
    (0..RATES.len() as u8).rev().find(|&i| rates & (1 << i) != 0)
}

pub fn probe(pci: PciDevice) {
    if crate::audio::present() {
        return;
    }
    let Some(mut t) = Transport::new(pci) else { return };
    if t.begin_init(0).is_none() {
        return;
    }
    let jacks = t.cfg32(0);
    let streams = t.cfg32(4);
    let chmaps = t.cfg32(8);
    let sig = IrqSignal::new();
    let has_irq = t.bind_signal(sig);
    let (Some(ctrl), Some(tx)) = (t.setup_queue(0, 16), t.setup_queue(2, 64)) else {
        klog!("virtio-sound: cannot set up queues");
        t.set_status(0);
        return;
    };
    let mut events = t.setup_queue(1, NEVENTS as u16).and_then(|q| Some((q, DmaBuf::new(NEVENTS * 8)?)));
    t.finish_init();
    if let Some((q, bufs)) = events.as_mut() {
        for i in 0..(q.size as usize).min(NEVENTS) {
            q.add(&[(bufs.pa + i * 8, 8, true)]);
        }
        q.kick();
    }
    let (Some(ctrl_buf), Some(tx_bufs)) = (DmaBuf::new(4096), DmaBuf::new(NPERIODS * 4096)) else {
        klog!("virtio-sound: out of memory");
        return;
    };
    let mut dev = VirtioSound {
        _t: t,
        ctrl,
        ctrl_buf,
        tx,
        tx_bufs,
        slot_size: 0,
        events,
        sig,
        has_irq,
        stream: 0,
        format: Format { rate: 48000, channels: 2 },
        rate_code: 7,
        period_frames: 0,
        free: Vec::new(),
        inflight: Vec::new(),
        queued: 0,
        started: false,
        errors: 0,
    };

    // Query all PCM streams and pick an output one.
    let n = (streams as usize).min(MAX_STREAMS);
    let mut req = [0u8; 16];
    req[0..4].copy_from_slice(&R_PCM_INFO.to_le_bytes());
    req[8..12].copy_from_slice(&(n as u32).to_le_bytes()); // start_id = 0, count
    req[12..16].copy_from_slice(&(PCM_INFO_SIZE as u32).to_le_bytes());
    if n == 0 || dev.control(&req, 4 + n * PCM_INFO_SIZE).is_err() {
        klog!("virtio-sound: no PCM streams ({} jacks, {} streams, {} chmaps)", jacks, streams, chmaps);
        return;
    }
    let mut chosen = None;
    for i in 0..n {
        let off = CTRL_RESP + 4 + i * PCM_INFO_SIZE;
        let info = parse_info(&dev.ctrl_buf.as_slice()[off..off + PCM_INFO_SIZE]);
        if info.direction != DIR_OUTPUT || info.formats & (1 << FMT_S16) == 0 || info.ch_max == 0 {
            continue;
        }
        let Some(rate) = pick_rate(info.rates) else { continue };
        let ch = if (info.ch_min..=info.ch_max).contains(&2) { 2 } else { info.ch_min.max(1) };
        chosen = Some((i as u32, rate, ch));
        break;
    }
    let Some((stream, rate_code, channels)) = chosen else {
        klog!("virtio-sound: no S16 output stream among {}", n);
        return;
    };
    let rate = RATES[rate_code as usize];
    dev.stream = stream;
    dev.rate_code = rate_code;
    dev.format = Format { rate, channels: channels as u32 };
    dev.period_frames = (rate / (1000 / PERIOD_MS)) as usize;
    dev.slot_size = (SLOT_DATA + dev.period_bytes()).next_multiple_of(64);
    if dev.slot_size * NPERIODS > dev.tx_bufs.len {
        klog!("virtio-sound: period too large");
        return;
    }
    dev.free = (0..NPERIODS).rev().collect();
    klog!(
        "virtio-sound: {} jacks, {} streams, {} chmaps; output stream {} ({})",
        jacks,
        streams,
        chmaps,
        stream,
        if has_irq { "irq" } else { "polled" }
    );
    crate::audio::register(Box::new(dev));
}
