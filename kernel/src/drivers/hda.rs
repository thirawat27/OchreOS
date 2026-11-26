//! Intel High Definition Audio (PCI class 04.03): controller and codec
//! driver for one PCM output stream.
//!
//! Controller: reset through GCTL.CRST, find codecs in STATESTS, send verbs
//! through the CORB/RIRB rings (or the immediate command registers when the
//! rings do not work). Codec: find the audio function group, read the
//! widget graph and pick an output pin (line out, speaker or headphone;
//! preferring pins whose jack reports something plugged in, then by default
//! configuration), then a path from it through mixers/selectors to a DAC.
//! Every widget on the path is powered up, unmuted at 0 dB and routed; the
//! pin gets its output (and EAPD) enabled.
//!
//! Playback uses the first output stream descriptor with a cyclic buffer of
//! `NPERIODS` periods of ~10 ms, one BDL entry each with IOC set. The mixer
//! refills the periods the DMA engine has finished (from LPIB), woken by the
//! buffer-completion interrupt (MSI/MSI-X or INTx) or by polling when no
//! interrupt is available. Format: 48 kHz (44.1 kHz if that is all the DAC
//! does), 16-bit, stereo.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::audio::{Driver, Format};
use crate::drivers::pci::PciDevice;
use crate::drivers::virtio::{DmaBuf, dma_barrier};
use crate::hal::{now_ns, udelay};
use crate::sched::WaitQueue;

// ---- controller registers
const GCAP: usize = 0x00;
const GCTL: usize = 0x08;
const STATESTS: usize = 0x0e;
const INTCTL: usize = 0x20;
const INTSTS: usize = 0x24;
const CORBLBASE: usize = 0x40;
const CORBUBASE: usize = 0x44;
const CORBWP: usize = 0x48;
const CORBRP: usize = 0x4a;
const CORBCTL: usize = 0x4c;
const CORBSIZE: usize = 0x4e;
const RIRBLBASE: usize = 0x50;
const RIRBUBASE: usize = 0x54;
const RIRBWP: usize = 0x58;
const RINTCNT: usize = 0x5a;
const RIRBCTL: usize = 0x5c;
const RIRBSTS: usize = 0x5d;
const RIRBSIZE: usize = 0x5e;
const IC: usize = 0x60;
const IR: usize = 0x64;
const ICS: usize = 0x68;
const SD_BASE: usize = 0x80;
const SD_STRIDE: usize = 0x20;

// ---- stream descriptor registers (relative to the descriptor)
const SD_CTL0: usize = 0x00; // SRST (0), RUN (1), IOCE (2), FEIE (3), DEIE (4)
const SD_CTL2: usize = 0x02; // stream tag in bits 7:4
const SD_STS: usize = 0x03; // BCIS (2), FIFOE (3), DESE (4)
const SD_LPIB: usize = 0x04;
const SD_CBL: usize = 0x08;
const SD_LVI: usize = 0x0c;
const SD_FMT: usize = 0x12;
const SD_BDPL: usize = 0x18;
const SD_BDPU: usize = 0x1c;

const GCTL_CRST: u32 = 1;
const INT_GIE: u32 = 1 << 31;
const CTL_SRST: u8 = 1;
const CTL_RUN: u8 = 2;
const CTL_IOCE: u8 = 4;
const STS_CLEAR: u8 = 0x1c;

// ---- codec verbs and parameters
const V_GET_PARAM: u32 = 0xf00;
const V_GET_CONN_LIST: u32 = 0xf02;
const V_SET_CONN_SEL: u32 = 0x701;
const V_SET_POWER: u32 = 0x705;
const V_SET_STREAM: u32 = 0x706;
const V_SET_PIN_CTL: u32 = 0x707;
const V_GET_PIN_SENSE: u32 = 0xf09;
const V_SET_EAPD: u32 = 0x70c;
const V_GET_CONFIG: u32 = 0xf1c;
const V4_SET_FORMAT: u32 = 0x2;
const V4_SET_AMP: u32 = 0x3;

const P_VENDOR: u32 = 0x00;
const P_NODES: u32 = 0x04;
const P_FG_TYPE: u32 = 0x05;
const P_WCAPS: u32 = 0x09;
const P_PCM: u32 = 0x0a;
const P_PIN_CAPS: u32 = 0x0c;
const P_IN_AMP: u32 = 0x0d;
const P_CONN_LEN: u32 = 0x0e;
const P_OUT_AMP: u32 = 0x12;

// Widget types (bits 23:20 of the audio widget capabilities).
const W_DAC: u32 = 0;
const W_MIXER: u32 = 2;
const W_SELECTOR: u32 = 3;
const W_PIN: u32 = 4;
// Widget capability bits.
const WC_IN_AMP: u32 = 1 << 1;
const WC_OUT_AMP: u32 = 1 << 2;
const WC_AMP_OVERRIDE: u32 = 1 << 3;
const WC_FMT_OVERRIDE: u32 = 1 << 4;
const WC_CONN_LIST: u32 = 1 << 8;
const WC_DIGITAL: u32 = 1 << 9;
const WC_POWER: u32 = 1 << 10;
// Pin capability bits.
const PC_PRESENCE: u32 = 1 << 2;
const PC_HP_DRIVE: u32 = 1 << 3;
const PC_OUTPUT: u32 = 1 << 4;
const PC_EAPD: u32 = 1 << 16;
// Default configuration device types.
const DEV_LINE_OUT: u32 = 0;
const DEV_SPEAKER: u32 = 1;
const DEV_HP_OUT: u32 = 2;

const STREAM_TAG: u8 = 1;
const NPERIODS: usize = 4;

#[inline]
fn rd8(a: usize) -> u8 {
    unsafe { (a as *const u8).read_volatile() }
}
#[inline]
fn rd16(a: usize) -> u16 {
    unsafe { (a as *const u16).read_volatile() }
}
#[inline]
fn rd32(a: usize) -> u32 {
    unsafe { (a as *const u32).read_volatile() }
}
#[inline]
fn wr8(a: usize, v: u8) {
    unsafe { (a as *mut u8).write_volatile(v) }
}
#[inline]
fn wr16(a: usize, v: u16) {
    unsafe { (a as *mut u16).write_volatile(v) }
}
#[inline]
fn wr32(a: usize, v: u32) {
    unsafe { (a as *mut u32).write_volatile(v) }
}

/// Spin until `f` holds or `us` microseconds pass.
fn poll_until(us: u64, mut f: impl FnMut() -> bool) -> bool {
    let end = now_ns() + us * 1000;
    loop {
        if f() {
            return true;
        }
        if now_ns() > end {
            return false;
        }
        core::hint::spin_loop();
    }
}

/// How verbs reach the codecs.
enum CmdIf {
    /// Command/response DMA rings: CORB at offset 0, RIRB at 2048.
    Rings { dma: DmaBuf, corb_n: usize, rirb_n: usize, rirb_rp: usize },
    /// Immediate command registers (IC/IR/ICS).
    Immediate,
}

struct Controller {
    base: usize,
    cmd: CmdIf,
}

impl Controller {
    fn reg(&self, o: usize) -> usize {
        self.base + o
    }

    /// Put the controller through reset and return the codec bitmask.
    fn reset(&mut self) -> Option<u16> {
        // Quiesce DMA engines a previous owner (firmware) may have left on.
        wr32(self.reg(INTCTL), 0);
        wr8(self.reg(CORBCTL), 0);
        wr8(self.reg(RIRBCTL), 0);
        let gcap = rd16(self.reg(GCAP));
        let nsd = ((gcap >> 12) & 0xf) + ((gcap >> 8) & 0xf) + ((gcap >> 3) & 0x1f);
        for i in 0..nsd as usize {
            let sd = self.reg(SD_BASE + i * SD_STRIDE);
            wr8(sd + SD_CTL0, rd8(sd + SD_CTL0) & !(CTL_RUN | CTL_IOCE));
        }
        poll_until(1000, || rd8(self.reg(CORBCTL)) & 2 == 0 && rd8(self.reg(RIRBCTL)) & 2 == 0);
        wr16(self.reg(STATESTS), 0x7fff);
        // Enter and leave reset.
        wr32(self.reg(GCTL), rd32(self.reg(GCTL)) & !GCTL_CRST);
        if !poll_until(100_000, || rd32(self.reg(GCTL)) & GCTL_CRST == 0) {
            klog!("hda: controller does not enter reset");
            return None;
        }
        udelay(100);
        wr32(self.reg(GCTL), rd32(self.reg(GCTL)) | GCTL_CRST);
        if !poll_until(100_000, || rd32(self.reg(GCTL)) & GCTL_CRST != 0) {
            klog!("hda: controller does not leave reset");
            return None;
        }
        // Codecs signal their presence within 521 us of reset.
        poll_until(10_000, || rd16(self.reg(STATESTS)) & 0x7fff != 0);
        udelay(1000);
        let codecs = rd16(self.reg(STATESTS)) & 0x7fff;
        wr16(self.reg(STATESTS), codecs);
        Some(codecs)
    }

    /// Set up and start the CORB/RIRB rings.
    fn setup_rings(&mut self, ok64: bool) -> bool {
        let Some(dma) = DmaBuf::new(4096) else { return false };
        if !ok64 && dma.pa >> 32 != 0 {
            return false;
        }
        // Largest supported ring size: bit 6 = 256, bit 5 = 16, bit 4 = 2 entries.
        let pick = |cap: u8| -> (u8, usize) {
            if cap & 0x40 != 0 {
                (2, 256)
            } else if cap & 0x20 != 0 {
                (1, 16)
            } else {
                (0, 2)
            }
        };
        let (cs, corb_n) = pick(rd8(self.reg(CORBSIZE)));
        let (rs, rirb_n) = pick(rd8(self.reg(RIRBSIZE)));
        wr8(self.reg(CORBSIZE), (rd8(self.reg(CORBSIZE)) & !3) | cs);
        wr8(self.reg(RIRBSIZE), (rd8(self.reg(RIRBSIZE)) & !3) | rs);
        let corb = dma.pa;
        let rirb = dma.pa + 2048;
        wr32(self.reg(CORBLBASE), corb as u32);
        wr32(self.reg(CORBUBASE), (corb as u64 >> 32) as u32);
        wr32(self.reg(RIRBLBASE), rirb as u32);
        wr32(self.reg(RIRBUBASE), (rirb as u64 >> 32) as u32);
        // Reset the CORB read pointer (not all controllers read the bit back).
        wr16(self.reg(CORBRP), 0x8000);
        poll_until(1000, || rd16(self.reg(CORBRP)) & 0x8000 != 0);
        wr16(self.reg(CORBRP), 0);
        poll_until(1000, || rd16(self.reg(CORBRP)) & 0x8000 == 0);
        wr16(self.reg(CORBWP), 0);
        wr16(self.reg(RIRBWP), 0x8000);
        // The response-interrupt flag is raised every 255 responses and
        // cleared after each one is read; the controller interrupt itself
        // stays disabled (INTCTL.CIE = 0). Some controllers (QEMU) pause the
        // CORB once RINTCNT responses are pending without that flag cycling.
        wr16(self.reg(RINTCNT), 0xff);
        wr8(self.reg(RIRBSTS), 0x05);
        wr8(self.reg(CORBCTL), 2); // CORBRUN
        wr8(self.reg(RIRBCTL), 3); // RIRBDMAEN | RINTCTL
        if !poll_until(1000, || rd8(self.reg(CORBCTL)) & 2 != 0 && rd8(self.reg(RIRBCTL)) & 2 != 0) {
            return false;
        }
        self.cmd = CmdIf::Rings { dma, corb_n, rirb_n, rirb_rp: 0 };
        true
    }

    fn stop_rings(&mut self) {
        wr8(self.reg(CORBCTL), 0);
        wr8(self.reg(RIRBCTL), 0);
        poll_until(1000, || rd8(self.reg(CORBCTL)) & 2 == 0 && rd8(self.reg(RIRBCTL)) & 2 == 0);
        self.cmd = CmdIf::Immediate;
    }

    /// Send one 32-bit command and return the solicited response.
    fn command(&mut self, c: u32) -> Option<u32> {
        let base = self.base;
        match &mut self.cmd {
            CmdIf::Rings { dma, corb_n, rirb_n, rirb_rp } => {
                let wp = (rd16(base + CORBWP) as usize & 0xff) + 1;
                let wp = wp % *corb_n;
                unsafe { dma.ptr::<u32>(wp * 4).write_volatile(c) };
                dma_barrier();
                wr16(base + CORBWP, wp as u16);
                let end = now_ns() + 50_000_000;
                loop {
                    let hw = rd16(base + RIRBWP) as usize & 0xff;
                    if hw != *rirb_rp {
                        *rirb_rp = (*rirb_rp + 1) % *rirb_n;
                        dma_barrier();
                        let resp = unsafe { dma.ptr::<u32>(2048 + *rirb_rp * 8).read_volatile() };
                        let ex = unsafe { dma.ptr::<u32>(2048 + *rirb_rp * 8 + 4).read_volatile() };
                        wr8(base + RIRBSTS, 0x05);
                        if ex & 0x10 != 0 {
                            continue; // unsolicited response
                        }
                        return Some(resp);
                    }
                    if now_ns() > end {
                        return None;
                    }
                    core::hint::spin_loop();
                }
            }
            CmdIf::Immediate => {
                if !poll_until(10_000, || rd16(base + ICS) & 1 == 0) {
                    return None;
                }
                wr16(base + ICS, 2); // clear IRV
                wr32(base + IC, c);
                wr16(base + ICS, 1); // ICB: send
                if !poll_until(50_000, || rd16(base + ICS) & 3 == 2) {
                    return None;
                }
                let r = rd32(base + IR);
                wr16(base + ICS, 2);
                Some(r)
            }
        }
    }
}

/// A codec with its address, used for sending verbs.
struct Codec<'a> {
    ctl: &'a mut Controller,
    cad: u32,
}

impl Codec<'_> {
    /// 12-bit verb with an 8-bit payload.
    fn verb(&mut self, nid: u8, verb: u32, payload: u8) -> Option<u32> {
        self.ctl.command(self.cad << 28 | (nid as u32) << 20 | verb << 8 | payload as u32)
    }
    /// 4-bit verb with a 16-bit payload.
    fn verb4(&mut self, nid: u8, verb: u32, payload: u16) -> Option<u32> {
        self.ctl.command(self.cad << 28 | (nid as u32) << 20 | verb << 16 | payload as u32)
    }
    fn param(&mut self, nid: u8, p: u32) -> u32 {
        self.verb(nid, V_GET_PARAM, p as u8).unwrap_or(0)
    }

    fn conn_list(&mut self, nid: u8) -> Vec<u8> {
        let raw = self.param(nid, P_CONN_LEN);
        let long = raw & 0x80 != 0;
        let len = (raw & 0x7f) as usize;
        let (per, bits) = if long { (2, 16) } else { (4, 8) };
        let mask = (1u32 << bits) - 1;
        let mut out: Vec<u8> = Vec::new();
        let mut i = 0;
        while i < len && out.len() < 64 {
            let r = self.verb(nid, V_GET_CONN_LIST, i as u8).unwrap_or(0);
            for k in 0..per {
                if i + k >= len {
                    break;
                }
                let e = (r >> (k * bits)) & mask;
                let n = (e & (mask >> 1)) as u8;
                let range = e & (1 << (bits - 1)) != 0;
                match out.last() {
                    Some(&prev) if range && n > prev => out.extend(prev + 1..=n),
                    _ => out.push(n),
                }
            }
            i += per;
        }
        out
    }
}

#[derive(Clone)]
struct Widget {
    nid: u8,
    caps: u32,
    pin_caps: u32,
    config: u32,
    conns: Vec<u8>,
}

impl Widget {
    fn kind(&self) -> u32 {
        (self.caps >> 20) & 0xf
    }
}

/// The widget graph of one audio function group.
struct Graph {
    afg: u8,
    widgets: Vec<Widget>,
    afg_out_amp: u32,
    afg_in_amp: u32,
    afg_pcm: u32,
}

impl Graph {
    fn get(&self, nid: u8) -> Option<&Widget> {
        self.widgets.iter().find(|w| w.nid == nid)
    }

    /// Path from `nid` to a DAC as (widget, connection index) pairs; the
    /// last element is the DAC.
    fn path(&self, nid: u8, depth: u32) -> Option<Vec<(u8, usize)>> {
        let w = self.get(nid)?;
        match w.kind() {
            W_DAC if w.caps & WC_DIGITAL == 0 => return Some(Vec::from([(nid, 0)])),
            W_PIN if depth == 0 => {}
            W_MIXER | W_SELECTOR if depth < 8 => {}
            _ => return None,
        }
        // Prefer a direct DAC connection, then go deeper.
        for pass in 0..2 {
            for (i, &c) in w.conns.iter().enumerate() {
                let direct = self.get(c).is_some_and(|x| x.kind() == W_DAC);
                if (pass == 0) != direct {
                    continue;
                }
                if let Some(mut p) = self.path(c, depth + 1) {
                    p.insert(0, (nid, i));
                    return Some(p);
                }
            }
        }
        None
    }
}

/// Score an output pin; None if it is not usable for analogue playback.
fn pin_score(w: &Widget, sense: u32) -> Option<u32> {
    if w.kind() != W_PIN || w.pin_caps & PC_OUTPUT == 0 || w.caps & WC_DIGITAL != 0 {
        return None;
    }
    let conn = w.config >> 30; // 0 jack, 1 none, 2 fixed, 3 both
    let dev = (w.config >> 20) & 0xf;
    if conn == 1 {
        return None;
    }
    let mut s = match dev {
        DEV_LINE_OUT | DEV_SPEAKER => 30,
        DEV_HP_OUT => 20,
        _ => return None,
    };
    if conn == 0 && w.pin_caps & PC_PRESENCE != 0 && sense & (1 << 31) != 0 {
        s += 40; // something is plugged into this jack
    }
    // Lower default association / sequence first.
    let assoc = (w.config >> 4) & 0xf;
    s += 15 - assoc.min(15);
    Some(s)
}

fn amp_gain(caps: u32) -> u16 {
    // 0 dB is at `offset`; never exceed the number of steps.
    let offset = caps & 0x7f;
    let steps = (caps >> 8) & 0x7f;
    offset.min(steps) as u16
}

/// The configured output: codec, DAC, path and format.
struct Output {
    cad: u32,
    dac: u8,
    pin: u8,
    path: Vec<(u8, usize)>,
    fmt: u16,
    rate: u32,
}

fn read_graph(c: &mut Codec) -> Option<Graph> {
    let nodes = c.param(0, P_NODES);
    let (start, count) = ((nodes >> 16) & 0xff, nodes & 0xff);
    let afg = (start..start + count).map(|n| n as u8).find(|&n| c.param(n, P_FG_TYPE) & 0xff == 1)?;
    c.verb(afg, V_SET_POWER, 0);
    udelay(100);
    let sub = c.param(afg, P_NODES);
    let (start, count) = ((sub >> 16) & 0xff, (sub & 0xff).min(128));
    let mut widgets = Vec::new();
    for n in start..start + count {
        let nid = n as u8;
        let caps = c.param(nid, P_WCAPS);
        let kind = (caps >> 20) & 0xf;
        let conns = if caps & WC_CONN_LIST != 0 { c.conn_list(nid) } else { Vec::new() };
        let (pin_caps, config) =
            if kind == W_PIN { (c.param(nid, P_PIN_CAPS), c.verb(nid, V_GET_CONFIG, 0).unwrap_or(0)) } else { (0, 0) };
        widgets.push(Widget { nid, caps, pin_caps, config, conns });
    }
    Some(Graph {
        afg,
        widgets,
        afg_out_amp: c.param(afg, P_OUT_AMP),
        afg_in_amp: c.param(afg, P_IN_AMP),
        afg_pcm: c.param(afg, P_PCM),
    })
}

/// Pick an output pin and its path; program the codec for playback.
fn setup_codec(ctl: &mut Controller, cad: u32) -> Option<Output> {
    let mut c = Codec { ctl, cad };
    let Some(vendor) = c.verb(0, V_GET_PARAM, P_VENDOR as u8) else {
        klog!("hda: codec {} does not respond", cad);
        return None;
    };
    let Some(g) = read_graph(&mut c) else {
        klog!("hda: codec {} ({:04x}:{:04x}) has no audio function group", cad, vendor >> 16, vendor & 0xffff);
        return None;
    };
    let mut best: Option<(u32, &Widget, Vec<(u8, usize)>)> = None;
    for w in g.widgets.iter().filter(|w| w.kind() == W_PIN) {
        let sense = if w.pin_caps & PC_PRESENCE != 0 { c.verb(w.nid, V_GET_PIN_SENSE, 0).unwrap_or(0) } else { 0 };
        let Some(score) = pin_score(w, sense) else { continue };
        let Some(path) = g.path(w.nid, 0) else { continue };
        if best.as_ref().is_none_or(|b| score > b.0) {
            best = Some((score, w, path));
        }
    }
    let Some((_, pin, path)) = best else {
        klog!("hda: codec {} ({:04x}:{:04x}) has no usable output path", cad, vendor >> 16, vendor & 0xffff);
        return None;
    };
    let dac = path.last()?.0;
    let dacw = g.get(dac)?;
    // Format: 16-bit stereo at 48 kHz, or 44.1 kHz if the DAC lacks 48 kHz.
    let pcm = if dacw.caps & WC_FMT_OVERRIDE != 0 { c.param(dac, P_PCM) } else { g.afg_pcm };
    let (fmt, rate) = if pcm & (1 << 6) == 0 && pcm & (1 << 5) != 0 { (0x4011u16, 44100) } else { (0x0011u16, 48000) };
    if pcm != 0 && pcm & (1 << 17) == 0 {
        klog!("hda: codec {}: DAC {:#x} does not report 16-bit support", cad, dac);
    }

    // Program every widget on the path, pin first.
    for &(nid, idx) in &path {
        let Some(w) = g.get(nid) else { continue };
        if w.caps & WC_POWER != 0 {
            c.verb(nid, V_SET_POWER, 0);
        }
        let out_caps = if w.caps & WC_AMP_OVERRIDE != 0 { c.param(nid, P_OUT_AMP) } else { g.afg_out_amp };
        let in_caps = if w.caps & WC_AMP_OVERRIDE != 0 { c.param(nid, P_IN_AMP) } else { g.afg_in_amp };
        if w.kind() != W_DAC && w.conns.len() > 1 && w.kind() != W_MIXER {
            c.verb(nid, V_SET_CONN_SEL, idx as u8);
        }
        if w.kind() == W_MIXER && w.caps & WC_IN_AMP != 0 {
            // Unmute the mixer input on our path: input amp, both channels.
            c.verb4(nid, V4_SET_AMP, 0x7000 | (idx as u16) << 8 | amp_gain(in_caps));
        }
        if w.caps & WC_OUT_AMP != 0 {
            c.verb4(nid, V4_SET_AMP, 0xb000 | amp_gain(out_caps));
        }
        if w.kind() == W_PIN {
            let hp = (w.config >> 20) & 0xf == DEV_HP_OUT && w.pin_caps & PC_HP_DRIVE != 0;
            c.verb(nid, V_SET_PIN_CTL, if hp { 0xc0 } else { 0x40 });
            if w.pin_caps & PC_EAPD != 0 {
                c.verb(nid, V_SET_EAPD, 0x02);
            }
        }
    }
    c.verb4(dac, V4_SET_FORMAT, fmt);
    c.verb(dac, V_SET_STREAM, STREAM_TAG << 4);
    let kind = match (pin.config >> 20) & 0xf {
        DEV_SPEAKER => "speaker",
        DEV_HP_OUT => "headphone",
        _ => "line out",
    };
    let route: Vec<u8> = path.iter().map(|p| p.0).collect();
    klog!(
        "hda: codec {} {:04x}:{:04x}, afg {:#x}, {} pin {:#x} via {:x?}",
        cad,
        vendor >> 16,
        vendor & 0xffff,
        g.afg,
        kind,
        pin.nid,
        route
    );
    Some(Output { cad, dac, pin: pin.nid, path, fmt, rate })
}

/// State shared with the interrupt handler.
struct IrqState {
    base: usize,
    sd: usize,
    sd_bit: u32,
    fired: AtomicBool,
    wq: WaitQueue,
}

fn hda_irq(ctx: usize) {
    let s = unsafe { &*(ctx as *const IrqState) };
    let ints = rd32(s.base + INTSTS);
    if ints == 0 || ints == 0xffff_ffff {
        return; // shared line, not ours (or device gone)
    }
    if ints & s.sd_bit != 0 {
        wr8(s.sd + SD_STS, STS_CLEAR);
    }
    if ints & (1 << 30) != 0 {
        wr8(s.base + RIRBSTS, 0x05);
    }
    s.fired.store(true, Ordering::Release);
    s.wq.wake_all();
}

struct Hda {
    ctl: Controller,
    out: Output,
    sd: usize,
    sd_bit: u32,
    bdl: DmaBuf,
    data: DmaBuf,
    period_frames: usize,
    irq: &'static IrqState,
    has_irq: bool,
    /// Next period to fill.
    wr: usize,
    /// Periods filled before the DMA engine is started.
    primed: usize,
    running: bool,
}

unsafe impl Send for Hda {}

impl Hda {
    fn period_bytes(&self) -> usize {
        self.period_frames * 4
    }

    fn sd_reset(&self) {
        let sd = self.sd;
        wr8(sd + SD_CTL0, rd8(sd + SD_CTL0) & !(CTL_RUN | CTL_IOCE));
        poll_until(10_000, || rd8(sd + SD_CTL0) & CTL_RUN == 0);
        wr8(sd + SD_CTL0, rd8(sd + SD_CTL0) | CTL_SRST);
        poll_until(10_000, || rd8(sd + SD_CTL0) & CTL_SRST != 0);
        udelay(5);
        wr8(sd + SD_CTL0, rd8(sd + SD_CTL0) & !CTL_SRST);
        poll_until(10_000, || rd8(sd + SD_CTL0) & CTL_SRST == 0);
        wr8(sd + SD_STS, STS_CLEAR);
    }

    /// Periods the DMA engine has finished playing and that may be refilled.
    fn free_periods(&self) -> usize {
        let pos = rd32(self.sd + SD_LPIB) as usize;
        let cur = (pos / self.period_bytes()).min(NPERIODS - 1);
        (cur + NPERIODS - self.wr) % NPERIODS
    }
}

impl Driver for Hda {
    fn name(&self) -> &'static str {
        "hda"
    }
    fn format(&self) -> Format {
        Format { rate: self.out.rate, channels: 2 }
    }
    fn period_frames(&self) -> usize {
        self.period_frames
    }

    fn start(&mut self) -> Result<(), ()> {
        self.sd_reset();
        let sd = self.sd;
        let pb = self.period_bytes();
        self.data.as_mut_slice().fill(0);
        for i in 0..NPERIODS {
            let e = i * 16;
            unsafe {
                self.bdl.ptr::<u64>(e).write_volatile((self.data.pa + i * pb) as u64);
                self.bdl.ptr::<u32>(e + 8).write_volatile(pb as u32);
                self.bdl.ptr::<u32>(e + 12).write_volatile(1); // IOC
            }
        }
        dma_barrier();
        wr32(sd + SD_BDPL, self.bdl.pa as u32);
        wr32(sd + SD_BDPU, (self.bdl.pa as u64 >> 32) as u32);
        wr32(sd + SD_CBL, (pb * NPERIODS) as u32);
        wr16(sd + SD_LVI, (NPERIODS - 1) as u16);
        wr16(sd + SD_FMT, self.out.fmt);
        wr8(sd + SD_CTL2, (rd8(sd + SD_CTL2) & 0x0f) | STREAM_TAG << 4);
        // The codec may have lost its stream setup (e.g. power management).
        let mut c = Codec { ctl: &mut self.ctl, cad: self.out.cad };
        c.verb4(self.out.dac, V4_SET_FORMAT, self.out.fmt);
        c.verb(self.out.dac, V_SET_STREAM, STREAM_TAG << 4);
        if self.has_irq {
            wr32(self.ctl.reg(INTCTL), rd32(self.ctl.reg(INTCTL)) | INT_GIE | self.sd_bit);
            wr8(sd + SD_CTL0, rd8(sd + SD_CTL0) | CTL_IOCE);
        }
        self.wr = 0;
        self.primed = 0;
        self.running = false;
        Ok(())
    }

    fn stop(&mut self) {
        self.sd_reset();
        wr32(self.ctl.reg(INTCTL), rd32(self.ctl.reg(INTCTL)) & !self.sd_bit);
        self.running = false;
    }

    fn wait_ready(&mut self, timeout_ms: u64) -> usize {
        if !self.running {
            return NPERIODS - self.primed;
        }
        let deadline = now_ns() + timeout_ms * 1_000_000;
        loop {
            let n = self.free_periods();
            if n > 0 || now_ns() >= deadline {
                return n;
            }
            if self.has_irq {
                let irq = self.irq;
                // Wake at least every 5 ms in case an interrupt is missed.
                let until = (now_ns() + 5_000_000).min(deadline);
                irq.wq.wait_until_timeout(Some(until), || irq.fired.swap(false, Ordering::AcqRel) || self.free_periods() > 0);
            } else {
                crate::sched::sleep_ms(2);
            }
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
        self.wr = (self.wr + 1) % NPERIODS;
        if !self.running {
            self.primed += 1;
            if self.primed >= NPERIODS {
                wr8(self.sd + SD_CTL0, rd8(self.sd + SD_CTL0) | CTL_RUN);
                self.running = true;
            }
        }
        Ok(())
    }
}

pub fn probe(pci: PciDevice) {
    if crate::audio::present() {
        return;
    }
    pci.enable(false);
    if pci.vendor == 0x8086 {
        // Intel: TCSEL (config 0x44 bits 2:0) = TC0, avoids pops on some chipsets.
        let v = pci.read32(0x44);
        pci.write32(0x44, v & !7);
    }
    let Some(base) = pci.map_bar(0) else {
        klog!("hda: BAR0 not mapped");
        return;
    };
    let mut ctl = Controller { base, cmd: CmdIf::Immediate };
    let gcap = rd16(ctl.reg(GCAP));
    let (oss, iss) = ((gcap >> 12) & 0xf, (gcap >> 8) & 0xf);
    let ok64 = gcap & 1 != 0;
    if oss == 0 {
        klog!("hda: controller has no output streams");
        return;
    }
    let Some(codecs) = ctl.reset() else { return };
    if codecs == 0 {
        klog!("hda: no codecs");
        return;
    }
    if !ctl.setup_rings(ok64) {
        klog!("hda: CORB/RIRB unavailable, using immediate commands");
        ctl.stop_rings();
    }
    let mut out = None;
    for cad in 0..15u32 {
        if codecs & (1 << cad) == 0 {
            continue;
        }
        // Fall back to immediate commands if the rings do not answer.
        if ctl.command(cad << 28 | V_GET_PARAM << 8 | P_VENDOR).is_none() && matches!(ctl.cmd, CmdIf::Rings { .. }) {
            klog!("hda: no response through CORB/RIRB, trying immediate commands");
            ctl.stop_rings();
        }
        if let Some(o) = setup_codec(&mut ctl, cad) {
            out = Some(o);
            break;
        }
    }
    let Some(out) = out else { return };

    let sd_index = iss as usize; // first output stream descriptor
    let sd = ctl.reg(SD_BASE + sd_index * SD_STRIDE);
    let sd_bit = 1u32 << sd_index;
    // ~10 ms periods; BDL buffers must be multiples of 128 bytes (32 frames).
    let period_frames = (out.rate as usize / 100).next_multiple_of(32);
    let (Some(bdl), Some(data)) = (DmaBuf::new(NPERIODS * 16), DmaBuf::new(NPERIODS * period_frames * 4)) else {
        klog!("hda: out of memory");
        return;
    };
    if !ok64 && (bdl.pa | data.pa) >> 32 != 0 {
        klog!("hda: DMA buffers above 4 GiB on a 32-bit controller");
        return;
    }
    let irq: &'static IrqState =
        Box::leak(Box::new(IrqState { base, sd, sd_bit, fired: AtomicBool::new(false), wq: WaitQueue::new() }));
    let mode = pci.setup_irq(hda_irq, irq as *const IrqState as usize);
    let dev = Hda {
        ctl,
        out,
        sd,
        sd_bit,
        bdl,
        data,
        period_frames,
        irq,
        has_irq: mode.is_some(),
        wr: 0,
        primed: 0,
        running: false,
    };
    dev.sd_reset();
    klog!(
        "hda: {:04x}:{:04x}, {} output streams, {}, {}",
        pci.vendor,
        pci.device,
        oss,
        if matches!(dev.ctl.cmd, CmdIf::Rings { .. }) { "CORB/RIRB" } else { "immediate commands" },
        mode.unwrap_or("polled")
    );
    crate::audio::register(Box::new(dev));
}
