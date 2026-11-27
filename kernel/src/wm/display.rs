//! Display backends: the firmware framebuffer (GOP) and virtio-gpu.
//!
//! The compositor works in 64-bit colour; backends convert to the 32-bit
//! scan-out format with ordered dithering.

use abi::Rect;
use gfx::Px;

pub trait Display: Send {
    fn size(&self) -> (u32, u32);
    /// Copy `r` from the 64-bit back buffer (stride = screen width) to the screen.
    fn present(&mut self, back: &[Px], stride: usize, r: Rect);
    /// Called once per frame after all `present` calls.
    fn flush(&mut self) {}
    /// Hardware cursor (32x32 ARGB8). Returns true if supported.
    fn set_cursor(&mut self, _img: &[u32], _hot: (u32, u32)) -> bool {
        false
    }
    fn move_cursor(&mut self, _x: i32, _y: i32) {}
    fn set_mode(&mut self, _w: u32, _h: u32) -> bool {
        false
    }
    fn name(&self) -> &'static str;
    /// Raw 32-bit framebuffer for the panic console (if linear).
    fn linear_fb(&self) -> Option<(*mut u32, usize)> {
        None
    }
}

/// Linear framebuffer provided by the bootloader.
pub struct LinearFb {
    pub base: *mut u32,
    pub width: u32,
    pub height: u32,
    pub stride: usize, // pixels
    /// Red/green/blue bit positions (for non-XRGB layouts).
    pub shifts: (u8, u8, u8),
}

unsafe impl Send for LinearFb {}

/// Convert a row of 64-bit pixels to 32-bit with dithering.
pub fn convert_row(src: &[Px], dst: *mut u32, x0: usize, y: usize, shifts: (u8, u8, u8)) {
    let std = shifts == (16, 8, 0);
    // Converted 256 pixels at a time (vector code in gfx), then copied out.
    let mut tmp = [0u32; 256];
    for (k, chunk) in src.chunks(tmp.len()).enumerate() {
        let off = k * tmp.len();
        let out = &mut tmp[..chunk.len()];
        gfx::dither_row(chunk, out, x0 + off, y);
        if !std {
            for v in out.iter_mut() {
                *v = ((*v >> 16) & 0xff) << shifts.0 | ((*v >> 8) & 0xff) << shifts.1 | (*v & 0xff) << shifts.2;
            }
        }
        for (i, &v) in out.iter().enumerate() {
            unsafe { dst.add(off + i).write_volatile(v) };
        }
    }
}

impl Display for LinearFb {
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
    fn present(&mut self, back: &[Px], stride: usize, r: Rect) {
        let r = r.intersect(&Rect::new(0, 0, self.width as i32, self.height as i32));
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            let y = y as usize;
            let src = &back[y * stride + r.x as usize..y * stride + r.right() as usize];
            let dst = unsafe { self.base.add(y * self.stride + r.x as usize) };
            convert_row(src, dst, r.x as usize, y, self.shifts);
        }
    }
    fn name(&self) -> &'static str {
        "framebuffer"
    }
    fn linear_fb(&self) -> Option<(*mut u32, usize)> {
        Some((self.base, self.stride))
    }
}
