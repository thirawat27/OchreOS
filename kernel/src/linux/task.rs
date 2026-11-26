//! Linux system calls: placeholder.

use alloc::sync::Arc;

use super::LinuxProc;
use super::nr::Sys;
use crate::hal::TrapFrame;
use crate::proc::Process;

pub fn dispatch(_p: &Arc<Process>, _lx: &LinuxProc, _s: Sys, _a: [usize; 6], _f: &mut TrapFrame) -> Option<Result<isize, isize>> {
    None
}
