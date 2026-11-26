//! Audio (placeholder until drivers are added).
use abi::err;
pub fn syscall(_n: usize, _a: [usize; 6]) -> Result<isize, isize> {
    Err(-err::ENOSYS)
}
pub fn close(_pid: u32, _id: u32) {}
pub fn write(_id: u32, _buf: usize, _len: usize) -> Result<isize, isize> {
    Err(-err::ENOSYS)
}
pub fn process_exited(_pid: u32) {}
pub fn set_volume(_v: u32) {}
