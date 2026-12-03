//! System-wide settings held by the kernel (applied by the Settings app and
//! persisted by it in `/home/settings.ini`).

use core::sync::atomic::{AtomicI64, Ordering};

use abi::{config, err};

static VALUES: [AtomicI64; 16] = [const { AtomicI64::new(0) }; 16];

pub fn init() {
    VALUES[config::TZ_OFFSET].store(7 * 60, Ordering::Relaxed); // Asia/Bangkok
    VALUES[config::VOLUME].store(80, Ordering::Relaxed);
    VALUES[config::MOUSE_SPEED].store(5, Ordering::Relaxed);
    VALUES[config::EFFECTS].store(1, Ordering::Relaxed);
}

pub fn get(key: usize) -> i64 {
    match key {
        config::KBD_LAYOUT => crate::input::LAYOUT.load(Ordering::Relaxed) as i64,
        config::TZ_OFFSET => crate::time::TZ_OFFSET_MIN.load(Ordering::Relaxed),
        config::RESOLUTION => {
            let (w, h) = crate::wm::screen_size();
            ((w as i64) << 16) | h as i64
        }
        k if k < VALUES.len() => VALUES[k].load(Ordering::Relaxed),
        _ => 0,
    }
}

pub fn set(key: usize, v: i64) -> Result<(), isize> {
    if key >= VALUES.len() {
        return Err(-err::EINVAL);
    }
    match key {
        // Switches: anything but 0 or 1 is a mistake.
        config::CLOCK_12H | config::ERA_CE | config::EFFECTS | config::DND if !(0..=1).contains(&v) => return Err(-err::EINVAL),
        config::KBD_LAYOUT => crate::input::set_layout((v & 1) as u32),
        config::TZ_OFFSET => crate::time::TZ_OFFSET_MIN.store(v.clamp(-12 * 60, 14 * 60), Ordering::Relaxed),
        config::RESOLUTION => {
            crate::wm::set_resolution((v >> 16) as u32, (v & 0xffff) as u32)?;
        }
        config::VOLUME => crate::audio::set_volume(v.clamp(0, 100) as u32),
        _ => {}
    }
    VALUES[key].store(v, Ordering::Relaxed);
    crate::wm::settings_changed(key as u32);
    Ok(())
}
