//! Sound effects: a small software mixer that feeds an Ochre audio stream.
//!
//! The C sound module (`c/i_ochresound.c`) hands over raw unsigned 8-bit
//! samples; a mixer thread turns the active channels into 16-bit stereo at
//! 22.05 kHz and adds the music synthesizer's output (`music.rs`).

use core::sync::atomic::{AtomicBool, Ordering};

use rt::sync::Mutex;

const CHANNELS: usize = 16;
const RATE: u32 = 22050;
/// Frames mixed per write (~23 ms).
const CHUNK: usize = 512;
/// How far ahead of the clock we may queue audio (ms): keeps effects snappy.
const AHEAD_MS: u64 = 70;

#[derive(Clone, Copy)]
struct Chan {
    data: *const u8,
    len: usize,
    /// 16.16 fixed-point position and step (source samples per output frame).
    pos: u64,
    step: u64,
    left: i32,
    right: i32,
    active: bool,
}

unsafe impl Send for Chan {}

const IDLE: Chan = Chan { data: core::ptr::null(), len: 0, pos: 0, step: 0, left: 0, right: 0, active: false };

static MIX: Mutex<[Chan; CHANNELS]> = Mutex::new([IDLE; CHANNELS]);
static RUNNING: AtomicBool = AtomicBool::new(false);

/// Volume 0..127 and separation 0..254 (128 = centre) to left/right gains (0..256).
fn gains(vol: i32, sep: i32) -> (i32, i32) {
    let v = vol.clamp(0, 127) * 2;
    let s = sep.clamp(0, 254);
    let l = v * (254 - s) / 254 * 3 / 2;
    let r = v * s / 254 * 3 / 2;
    (l.min(256), r.min(256))
}

fn mixer_thread() {
    let stream = match rt::audio::Stream::open(RATE, 2) {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut buf = [0i16; CHUNK * 2];
    let mut t0 = rt::time::uptime_ms();
    let mut written: u64 = 0; // frames since t0
    let mut first = true;
    while RUNNING.load(Ordering::Relaxed) {
        let mut any = crate::music::active();
        {
            let mut acc = [0i32; CHUNK * 2];
            if any {
                crate::music::render(&mut acc);
            }
            let mut m = MIX.lock();
            for c in m.iter_mut().filter(|c| c.active) {
                any = true;
                for f in 0..CHUNK {
                    let i = (c.pos >> 16) as usize;
                    if i >= c.len {
                        c.active = false;
                        break;
                    }
                    let s = (unsafe { *c.data.add(i) } as i32 - 128) << 8;
                    acc[f * 2] += (s * c.left) >> 8;
                    acc[f * 2 + 1] += (s * c.right) >> 8;
                    c.pos += c.step;
                }
            }
            if any {
                for (o, a) in buf.iter_mut().zip(acc.iter()) {
                    *o = (*a / 2).clamp(-32768, 32767) as i16;
                }
            }
        }
        if !any {
            rt::time::sleep_ms(8);
            t0 = rt::time::uptime_ms();
            written = 0;
            continue;
        }
        // Pace ourselves against the clock instead of filling the kernel ring.
        let ahead = written * 1000 / RATE as u64;
        let elapsed = rt::time::uptime_ms().saturating_sub(t0);
        if ahead > elapsed + AHEAD_MS {
            rt::time::sleep_ms(ahead - elapsed - AHEAD_MS);
        }
        if first {
            first = false;
            rt::println!("doom: sound effects playing");
        }
        if stream.write_all(&buf).is_err() {
            break;
        }
        written += CHUNK as u64;
    }
}

pub fn init() {
    // Audio is optional: without a device the game just stays silent.
    if rt::audio::info().present == 0 {
        return;
    }
    RUNNING.store(true, Ordering::Relaxed);
    if rt::thread::spawn(mixer_thread).is_err() {
        RUNNING.store(false, Ordering::Relaxed);
    }
}

/// Whether the mixer thread (and so an audio device) is running.
pub fn running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

pub fn shutdown() {
    RUNNING.store(false, Ordering::Relaxed);
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_snd_init() -> i32 {
    RUNNING.load(Ordering::Relaxed) as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_snd_shutdown() {
    shutdown();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ochre_snd_play(channel: i32, data: *const u8, len: i32, rate: i32, vol: i32, sep: i32) {
    if !RUNNING.load(Ordering::Relaxed) || channel < 0 || channel as usize >= CHANNELS || rate <= 0 || len <= 0 {
        return;
    }
    let (left, right) = gains(vol, sep);
    let step = ((rate as u64) << 16) / RATE as u64;
    MIX.lock()[channel as usize] = Chan { data, len: len as usize, pos: 0, step, left, right, active: true };
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_snd_params(channel: i32, vol: i32, sep: i32) {
    if channel < 0 || channel as usize >= CHANNELS {
        return;
    }
    let (l, r) = gains(vol, sep);
    let mut m = MIX.lock();
    let c = &mut m[channel as usize];
    c.left = l;
    c.right = r;
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_snd_stop(channel: i32) {
    if channel >= 0 && (channel as usize) < CHANNELS {
        MIX.lock()[channel as usize].active = false;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ochre_snd_playing(channel: i32) -> i32 {
    if channel >= 0 && (channel as usize) < CHANNELS { MIX.lock()[channel as usize].active as i32 } else { 0 }
}
