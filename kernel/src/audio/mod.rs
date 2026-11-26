//! Audio output: PCM streams opened by processes, mixed in software and fed
//! to one sound device.
//!
//! A process opens a stream with `AUDIO_OPEN(rate, channels)` and writes
//! interleaved `i16` samples to the returned descriptor. Each stream has a
//! ~250 ms ring buffer; `write` blocks while it is full. The mixer thread
//! ([`mixer_main`]) waits for the device to ask for a period (~10 ms), mixes
//! all streams into the device format with [`mixer::Mixer::mix`] and submits
//! it. When nothing has played for half a second the device is stopped and
//! the thread sleeps until a stream receives data.
//!
//! Drivers ([`Driver`]) are small: they program the hardware for one output
//! stream in the format they report and accept whole periods. The first
//! device that registers is used.

pub mod mixer;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use abi::{AudioInfo, config, err, sys};
pub use mixer::Format;
use mixer::{MAX_STREAMS, Mixer, Stream};

use crate::proc::{self, FdObj};
use crate::sched::{self, WaitQueue};
use crate::sync::{Once, SpinLock};

/// A sound device that plays one output stream of signed 16-bit samples.
pub trait Driver: Send {
    /// Short name for logs and `AudioInfo::driver` (at most 16 bytes).
    fn name(&self) -> &'static str;
    /// The PCM format the device was configured for.
    fn format(&self) -> Format;
    /// Frames in one period (the unit passed to [`Driver::submit`]).
    fn period_frames(&self) -> usize;
    /// Start playback. Periods may be submitted right after (and before the
    /// hardware actually runs: drivers may prime their buffers first).
    fn start(&mut self) -> Result<(), ()>;
    /// Stop playback; queued periods may be discarded.
    fn stop(&mut self);
    /// Block for at most `timeout_ms` until the device can take at least one
    /// more period. Returns how many periods can be submitted now (0 on
    /// timeout).
    fn wait_ready(&mut self, timeout_ms: u64) -> usize;
    /// Queue one period: `period_frames() * channels` interleaved samples.
    fn submit(&mut self, samples: &[i16]) -> Result<(), ()>;
}

struct Device {
    name: &'static str,
    format: Format,
}

static DEVICE: Once<Device> = Once::new();
static MIXER: SpinLock<Mixer> = SpinLock::named("mixer", Mixer::new());
/// Writers waiting for buffer space.
static SPACE_WQ: WaitQueue = WaitQueue::new();
/// The idle mixer thread waiting for samples.
static DATA_WQ: WaitQueue = WaitQueue::new();
static VOLUME: AtomicU32 = AtomicU32::new(80);
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// How long a blocked `write` waits for the device before giving up.
const WRITE_TIMEOUT_MS: u64 = 2000;
/// Largest copy from user memory in one step (bytes).
const CHUNK: usize = 16 * 1024;

/// True once a sound device has been registered.
pub fn present() -> bool {
    DEVICE.is_init()
}

/// Make `drv` the system's sound device and start its mixer thread.
/// Returns false (dropping `drv`) if a device is already registered.
pub fn register(drv: Box<dyn Driver>) -> bool {
    let format = drv.format();
    let name = drv.name();
    if !DEVICE.set(Device { name, format }) {
        klog!("audio: {} ignored, {} is already in use", name, DEVICE.get().map(|d| d.name).unwrap_or("?"));
        return false;
    }
    VOLUME.store(crate::config::get(config::VOLUME).clamp(0, 100) as u32, Ordering::Relaxed);
    klog!("audio: {} {} Hz {} ch", name, format.rate, format.channels);
    sched::spawn_kernel("mixer", move || mixer_main(drv));
    true
}

/// Mixer thread: runs the device while there is something to play.
fn mixer_main(mut drv: Box<dyn Driver>) {
    let fmt = drv.format();
    let period = drv.period_frames().max(1);
    let mut buf = alloc::vec![0i16; period * fmt.channels as usize];
    // Stop after ~0.5 s without any stream producing samples.
    let idle_limit = (fmt.rate as usize / 2 / period).max(1);
    let mut failures = 0u64;
    loop {
        DATA_WQ.wait_until(|| MIXER.lock().has_data());
        if failures > 0 {
            sched::sleep_ms(200 * failures.min(25));
        }
        if drv.start().is_err() {
            klog!("audio: {}: cannot start playback", drv.name());
            failures += 1;
            discard_all();
            continue;
        }
        let mut idle = 0;
        let mut stalls = 0;
        let mut ok = true;
        'run: loop {
            let n = drv.wait_ready(200);
            if n == 0 {
                stalls += 1;
                if stalls >= 10 {
                    klog!("audio: {}: device stopped consuming samples", drv.name());
                    ok = false;
                    break;
                }
                continue;
            }
            stalls = 0;
            for _ in 0..n {
                let gain = mixer::volume_gain(VOLUME.load(Ordering::Relaxed));
                let active = MIXER.lock().mix(&mut buf, fmt, gain);
                SPACE_WQ.wake_all();
                if drv.submit(&buf).is_err() {
                    klog!("audio: {}: submit failed", drv.name());
                    ok = false;
                    break 'run;
                }
                idle = if active { 0 } else { idle + 1 };
            }
            if idle >= idle_limit && !MIXER.lock().has_data() {
                break;
            }
        }
        drv.stop();
        if ok {
            failures = 0;
        } else {
            failures += 1;
            discard_all();
        }
    }
}

/// Throw away all queued samples (after a device error) so writers and
/// draining streams do not wait for a device that is not playing.
fn discard_all() {
    MIXER.lock().discard();
    SPACE_WQ.wake_all();
}

// ---- system calls ------------------------------------------------------------------

pub fn syscall(n: usize, a: [usize; 6]) -> Result<isize, isize> {
    match n {
        sys::AUDIO_OPEN => open(a[0], a[1]),
        sys::AUDIO_WRITE => {
            let p = proc::current_process().ok_or(-err::ESRCH)?;
            match p.get_fd(a[0])? {
                FdObj::Audio(id) => write(id, a[1], a[2]),
                _ => Err(-err::EBADF),
            }
        }
        sys::AUDIO_INFO => {
            let mut i = AudioInfo { volume: VOLUME.load(Ordering::Relaxed), ..Default::default() };
            if let Some(d) = DEVICE.get() {
                i.present = 1;
                i.rate = d.format.rate;
                i.channels = d.format.channels;
                let n = d.name.len().min(i.driver.len());
                i.driver[..n].copy_from_slice(&d.name.as_bytes()[..n]);
            }
            crate::mm::user::write_val(a[0], &i)?;
            Ok(0)
        }
        sys::AUDIO_VOLUME => crate::config::set(config::VOLUME, a[0].min(100) as i64).map(|_| 0),
        _ => Err(-err::ENOSYS),
    }
}

fn open(rate: usize, channels: usize) -> Result<isize, isize> {
    let dev = DEVICE.get().ok_or(-err::ENODEV)?;
    if !(1..=2).contains(&channels) || !(4000..=192_000).contains(&rate) {
        return Err(-err::EINVAL);
    }
    let p = proc::current_process().ok_or(-err::ESRCH)?;
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let s = Stream::new(id, p.pid, rate as u32, channels as u32, dev.format);
    {
        let mut m = MIXER.lock();
        if m.streams.len() >= MAX_STREAMS {
            return Err(-err::EBUSY);
        }
        m.streams.push(s);
    }
    match p.alloc_fd(FdObj::Audio(id)) {
        Ok(fd) => Ok(fd as isize),
        Err(e) => {
            MIXER.lock().streams.retain(|s| s.id != id);
            Err(e)
        }
    }
}

/// The descriptor was closed: the stream plays out what it has buffered and
/// is then freed by the mixer.
pub fn close(pid: u32, id: u32) {
    {
        let mut m = MIXER.lock();
        if let Some(s) = m.get(id) {
            if s.pid == pid {
                s.pid = 0;
            }
        }
        m.streams.retain(|s| !(s.is_draining() && s.queued() == 0));
    }
    SPACE_WQ.wake_all();
}

/// Queue samples from user memory; blocks while the stream buffer is full.
/// Returns the number of bytes accepted.
pub fn write(id: u32, buf: usize, len: usize) -> Result<isize, isize> {
    let pid = proc::current_pid();
    let total = len & !1;
    let mut done = 0;
    let mut tmp: Vec<i16> = Vec::new();
    while done < total {
        let mut space = 0;
        let mut gone = false;
        let deadline = crate::hal::now_ns() + WRITE_TIMEOUT_MS * 1_000_000;
        let ready = SPACE_WQ.wait_until_timeout(Some(deadline), || match MIXER.lock().get(id) {
            Some(s) if s.pid == pid => {
                space = s.space();
                space > 0
            }
            _ => {
                gone = true;
                true
            }
        });
        if gone {
            return if done > 0 { Ok(done as isize) } else { Err(-err::EBADF) };
        }
        if !ready {
            break; // timeout or the process is being killed
        }
        let n = (space * 2).min(total - done).min(CHUNK);
        tmp.resize(n / 2, 0);
        let bytes = unsafe { core::slice::from_raw_parts_mut(tmp.as_mut_ptr() as *mut u8, n) };
        crate::mm::user::copy_from_user(buf + done, bytes)?;
        let pushed = MIXER.lock().get(id).map(|s| s.push(&tmp)).unwrap_or(0);
        DATA_WQ.wake_all();
        if pushed == 0 {
            break; // only a partial frame was left
        }
        done += pushed * 2;
    }
    Ok(done as isize)
}

/// Free the streams a process still had open.
pub fn process_exited(pid: u32) {
    MIXER.lock().streams.retain(|s| s.pid != pid);
    SPACE_WQ.wake_all();
}

/// Master volume 0..100 (applied from the config setting).
pub fn set_volume(v: u32) {
    VOLUME.store(v.min(100), Ordering::Relaxed);
}
