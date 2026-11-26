//! Software mixer: per-stream ring buffers, sample-rate conversion and
//! summing into the device format.
//!
//! Every stream holds interleaved `i16` samples at its own rate and channel
//! count. [`Mixer::mix`] produces one device period: each stream is
//! resampled with linear interpolation (a 32.32 fixed-point read position
//! advancing by `src_rate / dev_rate` per output frame), up- or down-mixed to
//! the device channels, summed in 32 bits, scaled by the master volume and
//! saturated back to 16 bits. All arithmetic is integer; the kernel does not
//! use the FPU.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Maximum number of streams open at once (system-wide).
pub const MAX_STREAMS: usize = 16;
/// Per-stream buffering, in milliseconds.
pub const BUFFER_MS: u32 = 250;

/// Device-side PCM format (always signed 16-bit little-endian, interleaved).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: u32,
}

pub struct Stream {
    pub id: u32,
    /// Owning process; 0 once the descriptor is closed and the stream only
    /// drains what is left in its buffer.
    pub pid: u32,
    pub rate: u32,
    pub channels: u32,
    buf: VecDeque<i16>,
    cap: usize,
    /// Read position relative to the first buffered frame, 32.32 fixed point.
    pos: u64,
    /// Source frames per device frame, 32.32 fixed point.
    step: u64,
}

impl Stream {
    pub fn new(id: u32, pid: u32, rate: u32, channels: u32, dev: Format) -> Stream {
        let cap = (rate * channels * BUFFER_MS / 1000) as usize;
        Stream {
            id,
            pid,
            rate,
            channels,
            buf: VecDeque::with_capacity(cap),
            cap,
            pos: 0,
            step: ((rate as u64) << 32) / dev.rate as u64,
        }
    }

    /// Free space in samples (always a whole number of frames).
    pub fn space(&self) -> usize {
        let free = self.cap - self.buf.len();
        free - free % self.channels as usize
    }

    pub fn queued(&self) -> usize {
        self.buf.len()
    }

    pub fn is_draining(&self) -> bool {
        self.pid == 0
    }

    /// Append samples; returns how many were taken (whole frames only).
    pub fn push(&mut self, s: &[i16]) -> usize {
        let n = s.len().min(self.space());
        let n = n - n % self.channels as usize;
        self.buf.extend(s[..n].iter().copied());
        n
    }

    fn frames(&self) -> usize {
        self.buf.len() / self.channels as usize
    }

    /// Frame `i` as a stereo pair.
    fn frame(&self, i: usize) -> (i32, i32) {
        if self.channels == 1 {
            let v = self.buf[i] as i32;
            (v, v)
        } else {
            let b = i * self.channels as usize;
            (self.buf[b] as i32, self.buf[b + 1] as i32)
        }
    }

    /// Add up to `acc.len() / 2` stereo frames of this stream to `acc`.
    /// Returns true if any sample was produced.
    fn mix_into(&mut self, acc: &mut [i32]) -> bool {
        let avail = self.frames();
        let mut produced = false;
        for out in acc.as_chunks_mut::<2>().0 {
            let i = (self.pos >> 32) as usize;
            if i >= avail {
                break;
            }
            let (l, r) = if i + 1 < avail {
                // Linear interpolation with a 15-bit weight (fits i32).
                let w = ((self.pos >> 17) & 0x7fff) as i32;
                let (l0, r0) = self.frame(i);
                let (l1, r1) = self.frame(i + 1);
                (l0 + (((l1 - l0) * w) >> 15), r0 + (((r1 - r0) * w) >> 15))
            } else if self.is_draining() {
                // Last frame of a closed stream: nothing to interpolate towards.
                self.frame(i)
            } else {
                // Wait for the writer to supply the next frame.
                break;
            };
            out[0] += l;
            out[1] += r;
            self.pos += self.step;
            produced = true;
        }
        let used = ((self.pos >> 32) as usize).min(avail);
        self.buf.drain(..used * self.channels as usize);
        self.pos -= (used as u64) << 32;
        produced
    }
}

pub struct Mixer {
    pub streams: Vec<Stream>,
    /// Scratch accumulator (stereo, 32-bit).
    acc: Vec<i32>,
}

impl Mixer {
    pub const fn new() -> Mixer {
        Mixer { streams: Vec::new(), acc: Vec::new() }
    }

    pub fn get(&mut self, id: u32) -> Option<&mut Stream> {
        self.streams.iter_mut().find(|s| s.id == id)
    }

    /// Drop all queued samples; closed streams go away.
    pub fn discard(&mut self) {
        for s in self.streams.iter_mut() {
            s.buf.clear();
            s.pos = 0;
        }
        self.streams.retain(|s| !s.is_draining());
    }

    /// True if any stream has samples waiting.
    pub fn has_data(&self) -> bool {
        self.streams.iter().any(|s| s.queued() > 0)
    }

    /// Fill `out` (one period, interleaved in `dev` format) with the mix of
    /// all streams scaled by `gain` (16.16 fixed point). Drained streams of
    /// closed descriptors are freed. Returns true if any stream contributed.
    pub fn mix(&mut self, out: &mut [i16], dev: Format, gain: u32) -> bool {
        let ch = dev.channels.max(1) as usize;
        let frames = out.len() / ch;
        self.acc.clear();
        self.acc.resize(frames * 2, 0);
        let mut active = false;
        for s in self.streams.iter_mut() {
            active |= s.mix_into(&mut self.acc);
        }
        // Closed streams disappear once they have played out.
        self.streams.retain(|s| !(s.is_draining() && s.queued() == 0));
        let g = gain as i64;
        let sat = |v: i32| ((v as i64 * g) >> 16).clamp(i16::MIN as i64, i16::MAX as i64) as i16;
        for (f, o) in self.acc.as_chunks::<2>().0.iter().zip(out.chunks_exact_mut(ch)) {
            match ch {
                1 => o[0] = sat((f[0] + f[1]) / 2),
                _ => {
                    o[0] = sat(f[0]);
                    o[1] = sat(f[1]);
                    for x in o[2..].iter_mut() {
                        *x = 0;
                    }
                }
            }
        }
        active
    }
}

/// Master volume 0..100 to a 16.16 gain with a cubic (roughly perceptual)
/// curve: 50 % is about -18 dB, 80 % about -6 dB, 100 % is unity.
pub fn volume_gain(v: u32) -> u32 {
    let v = v.min(100) as u64;
    (v * v * v * 65536 / 1_000_000) as u32
}
