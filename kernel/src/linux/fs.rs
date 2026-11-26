//! Linux system calls: placeholder.

use alloc::sync::Arc;

use super::nr::Sys;
use crate::proc::Process;

pub fn dispatch(_p: &Arc<Process>, _s: Sys, _a: [usize; 6]) -> Option<Result<isize, isize>> {
    None
}
