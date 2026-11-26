//! Shared memory objects (`SHM_CREATE`) and mapping descriptors (`MMAP_FD`).
//!
//! An object is a fixed set of zeroed frames. Descriptors (`FdObj::Shm`) and
//! mappings (the `owner` of a `Vma`) hold references to it; the frames are
//! freed when the last of them goes, whichever order processes close, unmap or
//! exit in. A descriptor passed to a child at spawn shares the object.
//!
//! Mapping a regular file gives a private copy of its contents (later writes
//! to the mapping never reach the file, and the mapping does not see later
//! writes to the file).

use alloc::sync::Arc;
use alloc::vec::Vec;

use abi::err;

use crate::mm::paging::flags;
use crate::mm::{PAGE_SIZE, frame};
use crate::proc::FdObj;

pub struct ShmObj {
    frames: Vec<usize>,
}

impl core::fmt::Debug for ShmObj {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "ShmObj({} pages)", self.frames.len())
    }
}

impl ShmObj {
    pub fn len(&self) -> usize {
        self.frames.len() * PAGE_SIZE
    }
    pub fn frames(&self) -> &[usize] {
        &self.frames
    }
}

impl Drop for ShmObj {
    fn drop(&mut self) {
        for &pa in &self.frames {
            frame::free(pa);
        }
    }
}

/// Largest object or file mapping: half of the free memory (the kernel must
/// keep working) and never more than 1 TiB.
fn limit() -> usize {
    (frame::stats().1 / 2).min(1 << 40)
}

/// `SHM_CREATE(len)` -> descriptor of a new zero-filled object of `len` bytes
/// (rounded up to whole pages).
pub fn sys_create(len: usize) -> Result<isize, isize> {
    if len == 0 || len > limit() {
        return Err(if len == 0 { -err::EINVAL } else { -err::ENOMEM });
    }
    let pages = len.div_ceil(PAGE_SIZE);
    let mut frames = Vec::new();
    frames.try_reserve_exact(pages).map_err(|_| -err::ENOMEM)?;
    for _ in 0..pages {
        match frame::alloc_zeroed() {
            Some(pa) => frames.push(pa),
            None => {
                // Dropping the partial object frees what was taken.
                drop(ShmObj { frames });
                return Err(-err::ENOMEM);
            }
        }
    }
    let obj = Arc::new(ShmObj { frames });
    let p = crate::proc::current_process().ok_or(-err::ESRCH)?;
    p.alloc_fd(FdObj::Shm(obj)).map(|fd| fd as isize)
}

/// Page-table flags for `prot` (`abi::mmap` bits), refusing W+X.
fn prot_flags(prot: usize) -> Result<usize, isize> {
    let mut fl = 0;
    if prot & abi::mmap::WRITE != 0 {
        fl |= flags::WRITE;
    }
    if prot & abi::mmap::EXEC != 0 {
        fl |= flags::EXEC;
    }
    if fl & flags::WRITE != 0 && fl & flags::EXEC != 0 {
        return Err(-err::EINVAL);
    }
    Ok(fl)
}

/// `MMAP_FD(fd, len, prot, offset)` -> address. A shared memory object is
/// mapped shared (`offset` and the range must lie inside it, `offset` page
/// aligned); a regular file opened for reading is copied into a private area.
pub fn sys_mmap_fd(fd: usize, len: usize, prot: usize, offset: usize) -> Result<isize, isize> {
    if len == 0 || !offset.is_multiple_of(PAGE_SIZE) {
        return Err(-err::EINVAL);
    }
    let fl = prot_flags(prot)?;
    let p = crate::proc::current_process().ok_or(-err::ESRCH)?;
    match p.get_fd(fd)? {
        FdObj::Shm(obj) => {
            let end = offset.checked_add(len).ok_or(-err::EINVAL)?;
            if end > obj.len() {
                return Err(-err::EINVAL);
            }
            let first = offset / PAGE_SIZE;
            let pages = len.div_ceil(PAGE_SIZE);
            let mut a = p.aspace.lock();
            a.map_object(obj, first, pages, fl).map(|va| va as isize).map_err(|_| -err::ENOMEM)
        }
        FdObj::File(f) => {
            if f.flags & abi::open::READ == 0 {
                return Err(-err::EACCES);
            }
            let st = f.inode.stat();
            if st.is_dir != 0 {
                return Err(-err::EISDIR);
            }
            let size = st.size as usize;
            let avail = size.saturating_sub(offset);
            if offset > size || len > avail.next_multiple_of(PAGE_SIZE).max(PAGE_SIZE) || len > limit() {
                return Err(-err::EINVAL);
            }
            // Read the part of the file that falls into the mapping, outside any lock.
            let n = len.min(avail);
            let mut data = Vec::new();
            data.try_reserve_exact(n).map_err(|_| -err::ENOMEM)?;
            data.resize(n, 0);
            let mut done = 0;
            while done < n {
                let k = f.inode.read_at((offset + done) as u64, &mut data[done..])?;
                if k == 0 {
                    break;
                }
                done += k;
            }
            let mut a = p.aspace.lock();
            let va = a.mmap_anon(len, fl).map_err(|_| -err::ENOMEM)?;
            if a.populate(va, len, &data[..done], 0).is_err() {
                let _ = a.unmap(va, len);
                return Err(-err::ENOMEM);
            }
            Ok(va as isize)
        }
        _ => Err(-err::ENODEV),
    }
}
