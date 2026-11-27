//! Boot splash: the pre-rendered image `/sys/boot/splash.png` (made by
//! tools/boot/gen_splash.py) is painted straight onto the firmware
//! framebuffer right after the bootloader hands over, instead of scrolling
//! kernel log text. The window server later takes the decoded image over,
//! animates a spinner on it and cross-fades into the desktop.
//!
//! Booting with `verbose` on the kernel command line keeps the text log.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::boot::Framebuffer;
use crate::sync::SpinLock;

/// The decoded splash (8-bit ARGB), kept for the window server.
static IMAGE: SpinLock<Option<image::Image>> = SpinLock::new(None);
static QUIET: AtomicBool = AtomicBool::new(false);
static VERBOSE: AtomicBool = AtomicBool::new(false);

/// Record the boot options (called once, before anything is drawn).
pub fn configure(cmdline: &str) {
    VERBOSE.store(cmdline.split_whitespace().any(|w| w == "verbose"), Ordering::Relaxed);
}

/// Find a file in the (ustar) initrd without mounting it.
fn tar_find(data: &[u8], want: &str) -> Option<&'static [u8]> {
    let mut off = 0;
    while off + 512 <= data.len() {
        let h = &data[off..off + 512];
        if h.iter().all(|&b| b == 0) {
            break;
        }
        fn cstr(b: &[u8]) -> &str {
            let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
            core::str::from_utf8(&b[..n]).unwrap_or("")
        }
        let name = cstr(&h[0..100]);
        let prefix = if &h[257..262] == b"ustar" { cstr(&h[345..500]) } else { "" };
        let size = h[124..136].iter().take_while(|&&c| c != 0 && c != b' ').fold(0usize, |a, &c| a * 8 + (c.wrapping_sub(b'0') as usize & 7));
        let body = off + 512;
        let matches = |n: &str| n.trim_start_matches("./").trim_start_matches('/') == want;
        let full = if prefix.is_empty() { matches(name) } else { matches(&alloc::format!("{}/{}", prefix, name)) };
        if full && body + size <= data.len() {
            // The initrd stays mapped for the kernel's lifetime.
            return Some(unsafe { core::slice::from_raw_parts(data.as_ptr().add(body), size) });
        }
        off = body + size.div_ceil(512) * 512;
    }
    None
}

/// A file of the initrd the boot loader loaded (it stays mapped for the
/// kernel's lifetime), found by its path inside the archive.
pub fn initrd_file(path: &str) -> Option<&'static [u8]> {
    crate::drivers::block::boot_file(abi::boot_file::INITRD).ok().and_then(|d| tar_find(d, path))
}

/// Paint the splash on the firmware framebuffer. Returns true if it was shown.
pub fn early(fb: &Framebuffer, initrd: Option<&'static [u8]>, cmdline: &str) -> bool {
    let _ = cmdline;
    if VERBOSE.load(Ordering::Relaxed) {
        return false;
    }
    let Some(png) = initrd.and_then(|d| tar_find(d, "boot/splash.png")) else {
        klog!("splash: /sys/boot/splash.png not found, using the text console");
        return false;
    };
    let img = match image::decode(png) {
        Ok(i) => i,
        Err(_) => {
            klog!("splash: cannot decode boot/splash.png, using the text console");
            return false;
        }
    };
    draw_cover(fb, &img);
    *IMAGE.lock() = Some(img);
    QUIET.store(true, Ordering::Relaxed);
    // Stop echoing the log to the screen before logging anything else.
    crate::log::CONSOLE_ECHO.store(false, Ordering::Relaxed);
    klog!("splash: shown ({}x{})", fb.width, fb.height);
    true
}

/// Scale the image to cover the framebuffer (centre crop, nearest sample:
/// this is a one-off draw before the compositor takes over).
fn draw_cover(fb: &Framebuffer, img: &image::Image) {
    let (w, h) = (fb.width as i64, fb.height as i64);
    let (iw, ih) = (img.width as i64, img.height as i64);
    if iw == 0 || ih == 0 {
        return;
    }
    let (sw, sh) = if w * ih > h * iw { (w, ih * w / iw) } else { (iw * h / ih, h) };
    let ox = (sw - w) / 2;
    let oy = (sh - h) / 2;
    let base = fb.virt as *mut u32;
    let (rs, gs, bs) = fb.shifts;
    for y in 0..h {
        let sy = ((y + oy) * ih / sh).clamp(0, ih - 1);
        let row = unsafe { base.add(y as usize * fb.pitch / 4) };
        for x in 0..w {
            let sx = ((x + ox) * iw / sw).clamp(0, iw - 1);
            let p = img.pixels[(sy * iw + sx) as usize];
            let v = ((p >> 16) & 0xff) << rs | ((p >> 8) & 0xff) << gs | (p & 0xff) << bs;
            unsafe { row.add(x as usize).write_volatile(v) };
        }
    }
}

/// The decoded splash for the window server: the one already shown on the
/// firmware framebuffer, or (when there was none, e.g. virtio-gpu only)
/// freshly loaded from /sys. None for a verbose boot.
pub fn take_image() -> Option<image::Image> {
    if VERBOSE.load(Ordering::Relaxed) {
        return None;
    }
    if let Some(img) = IMAGE.lock().take() {
        return Some(img);
    }
    let img = crate::fs::read_file("/sys/boot/splash.png").ok().and_then(|d| image::decode(&d).ok());
    if img.is_some() {
        QUIET.store(true, Ordering::Relaxed);
        klog!("splash: shown by the window server");
    }
    img
}
