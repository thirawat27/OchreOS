//! Audio output: 16-bit signed PCM streams mixed by the kernel.

use crate::sys::{self, call1, call2, call3, check};
use abi::AudioInfo;

pub struct Stream {
    fd: usize,
}

impl Stream {
    /// Open an output stream at `rate` Hz with `channels` (1 or 2).
    pub fn open(rate: u32, channels: u32) -> Result<Stream, isize> {
        check(call2(sys::AUDIO_OPEN, rate as usize, channels as usize)).map(|fd| Stream { fd })
    }
    /// Queue interleaved i16 samples. Blocks while the stream buffer is full.
    pub fn write(&self, samples: &[i16]) -> Result<usize, isize> {
        check(call3(sys::WRITE, self.fd, samples.as_ptr() as usize, samples.len() * 2)).map(|b| b / 2)
    }
    pub fn write_all(&self, mut s: &[i16]) -> Result<(), isize> {
        while !s.is_empty() {
            let n = self.write(s)?;
            if n == 0 {
                break;
            }
            s = &s[n..];
        }
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        call1(sys::CLOSE, self.fd);
    }
}

pub fn info() -> AudioInfo {
    let mut i = AudioInfo::default();
    call1(sys::AUDIO_INFO, &mut i as *mut AudioInfo as usize);
    i
}

pub fn set_volume(v: u32) {
    call1(sys::AUDIO_VOLUME, v as usize);
}
