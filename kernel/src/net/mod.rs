//! Networking (placeholder until the smoltcp stack is wired up).
use abi::err;
pub fn syscall(_n: usize, _a: [usize; 6]) -> Result<isize, isize> {
    Err(-err::ENOSYS)
}
pub fn close(_id: u32) {}
pub fn recv(_id: u32, _buf: usize, _len: usize, _t: Option<u64>) -> Result<isize, isize> {
    Err(-err::ENOSYS)
}
pub fn send(_id: u32, _buf: usize, _len: usize) -> Result<isize, isize> {
    Err(-err::ENOSYS)
}
