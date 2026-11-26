//! Checked access to user memory.
//!
//! The kernel never dereferences user pointers directly (SMAP/PAN stay on at
//! all times). Instead each page is validated against the address space's
//! VMAs, faulted in if needed, translated, and copied through the direct map.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::vmm::AddressSpace;
use super::{PAGE_SIZE, p2v};
use crate::sync::SpinLock;
use abi::layout;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fault;

fn check_range(addr: usize, len: usize) -> Result<(), Fault> {
    // Nothing is read or written for an empty range, so its address does not
    // matter (an empty slice or `""` in Rust has a dangling pointer).
    if len == 0 {
        return Ok(());
    }
    let end = addr.checked_add(len).ok_or(Fault)?;
    if addr < layout::USER_MIN || end > layout::USER_MAX {
        return Err(Fault);
    }
    Ok(())
}

pub fn copy_from(aspace: &SpinLock<AddressSpace>, src: usize, dst: &mut [u8]) -> Result<(), Fault> {
    check_range(src, dst.len())?;
    let mut done = 0;
    while done < dst.len() {
        let va = src + done;
        let n = (PAGE_SIZE - (va % PAGE_SIZE)).min(dst.len() - done);
        let mut a = aspace.lock();
        let pa = a.resolve(va, false).ok_or(Fault)?;
        unsafe { core::ptr::copy_nonoverlapping(p2v(pa) as *const u8, dst.as_mut_ptr().add(done), n) };
        drop(a);
        done += n;
    }
    Ok(())
}

pub fn copy_to(aspace: &SpinLock<AddressSpace>, dst: usize, src: &[u8]) -> Result<(), Fault> {
    check_range(dst, src.len())?;
    let mut done = 0;
    while done < src.len() {
        let va = dst + done;
        let n = (PAGE_SIZE - (va % PAGE_SIZE)).min(src.len() - done);
        let mut a = aspace.lock();
        let pa = a.resolve(va, true).ok_or(Fault)?;
        unsafe { core::ptr::copy_nonoverlapping(src.as_ptr().add(done), p2v(pa) as *mut u8, n) };
        drop(a);
        done += n;
    }
    Ok(())
}

// ---- helpers working on the current process --------------------------------

fn with_current<R>(f: impl FnOnce(&SpinLock<AddressSpace>) -> R) -> R {
    let p = crate::proc::current_process().expect("user copy outside a process");
    f(&p.aspace)
}

pub fn copy_from_user(src: usize, dst: &mut [u8]) -> Result<(), Fault> {
    with_current(|a| copy_from(a, src, dst))
}

pub fn copy_to_user(dst: usize, src: &[u8]) -> Result<(), Fault> {
    with_current(|a| copy_to(a, dst, src))
}

pub fn read_bytes(src: usize, len: usize) -> Result<Vec<u8>, Fault> {
    if len > 64 << 20 {
        return Err(Fault);
    }
    let mut v = vec![0u8; len];
    copy_from_user(src, &mut v)?;
    Ok(v)
}

/// Longest string argument accepted by [`read_str`].
pub const MAX_STR: usize = 4096;

/// Read a UTF-8 string argument. A bad pointer is a [`Fault`] (`EFAULT`,
/// which kills the caller); a string that is too long or not UTF-8 is an
/// ordinary error (`EINVAL`) the program can handle.
pub fn read_str(src: usize, len: usize) -> Result<String, isize> {
    if len > MAX_STR {
        return Err(-abi::err::EINVAL);
    }
    let v = read_bytes(src, len)?;
    String::from_utf8(v).map_err(|_| -abi::err::EINVAL)
}

pub fn read_val<T: Copy>(src: usize) -> Result<T, Fault> {
    let mut v = core::mem::MaybeUninit::<T>::uninit();
    let bytes = unsafe { core::slice::from_raw_parts_mut(v.as_mut_ptr() as *mut u8, core::mem::size_of::<T>()) };
    copy_from_user(src, bytes)?;
    Ok(unsafe { v.assume_init() })
}

pub fn write_val<T: Copy>(dst: usize, val: &T) -> Result<(), Fault> {
    let bytes = unsafe { core::slice::from_raw_parts(val as *const T as *const u8, core::mem::size_of::<T>()) };
    copy_to_user(dst, bytes)
}

pub fn write_slice<T: Copy>(dst: usize, vals: &[T]) -> Result<(), Fault> {
    let bytes = unsafe { core::slice::from_raw_parts(vals.as_ptr() as *const u8, core::mem::size_of_val(vals)) };
    copy_to_user(dst, bytes)
}
