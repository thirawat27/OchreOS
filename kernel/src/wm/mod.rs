//! Window server (temporary minimal version used while bringing up input).

use core::sync::atomic::{AtomicI32, Ordering};

use crate::sched::WaitQueue;
use abi::err;

static INPUT_WQ: WaitQueue = WaitQueue::new();
static CX: AtomicI32 = AtomicI32::new(100);
static CY: AtomicI32 = AtomicI32::new(100);

pub fn input_ready() {
    INPUT_WQ.wake_all();
}
pub fn layout_changed() {}
pub fn process_exited(_pid: u32) {}
pub fn notify_crash(_pid: u32, _name: &str, _kind: i32) {}
pub fn window_count(_pid: u32) -> usize {
    0
}
pub fn panic_takeover() {}
pub fn screen_size() -> (u32, u32) {
    (0, 0)
}
pub fn set_resolution(_w: u32, _h: u32) -> Result<(), isize> {
    Err(-err::ENOSYS)
}
pub fn settings_changed(_k: u32) {}
pub fn syscall(_n: usize, _a: [usize; 6]) -> Result<isize, isize> {
    Err(-err::ENOSYS)
}

/// Echo input to the console (M3 test).
pub fn input_echo_main() {
    loop {
        INPUT_WQ.wait_until(|| crate::input::HAVE_INPUT.load(Ordering::Relaxed));
        while let Some(e) = crate::input::pop() {
            match e {
                crate::input::InputEvent::Key { pressed: true, ch, code, .. } => {
                    if let Some(c) = char::from_u32(ch).filter(|_| ch != 0) {
                        klog!("input: key {:#x} '{}'", code, c);
                    } else {
                        klog!("input: key {:#x}", code);
                    }
                }
                crate::input::InputEvent::MouseRel { dx, dy, .. } => {
                    CX.fetch_add(dx, Ordering::Relaxed);
                    CY.fetch_add(dy, Ordering::Relaxed);
                }
                crate::input::InputEvent::MouseAbs { x, y, .. } => {
                    CX.store((x / 32) as i32, Ordering::Relaxed);
                    CY.store((y / 32) as i32, Ordering::Relaxed);
                }
                crate::input::InputEvent::Buttons { buttons } => {
                    klog!("input: mouse at {},{} buttons {:#x}", CX.load(Ordering::Relaxed), CY.load(Ordering::Relaxed), buttons)
                }
                _ => {}
            }
        }
        crate::sched::sleep_ms(5);
    }
}
