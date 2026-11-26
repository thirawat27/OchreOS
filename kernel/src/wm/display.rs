//! Display backends: the firmware framebuffer (GOP) and virtio-gpu.

use abi::Rect;

pub trait Display: Send {
    fn size(&self) -> (u32, u32);
    /// Copy `r` from the back buffer (stride = screen width) to the screen.
    fn present(&mut self, back: &[u32], stride: usize, r: Rect);
    /// Called once per frame after all `present` calls.
    fn flush(&mut self) {}
    /// Hardware cursor support: returns true if the cursor is drawn by hardware.
    fn set_cursor(&mut self, _img: &[u32], _w: u32, _h: u32, _hot: (u32, u32)) -> bool {
        false
    }
    fn move_cursor(&mut self, _x: i32, _y: i32) {}
    fn set_mode(&mut self, _w: u32, _h: u32) -> bool {
        false
    }
    fn name(&self) -> &'static str;
    /// Raw framebuffer for the panic console (if linear).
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

impl Display for LinearFb {
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
    fn present(&mut self, back: &[u32], stride: usize, r: Rect) {
        let r = r.intersect(&Rect::new(0, 0, self.width as i32, self.height as i32));
        if r.is_empty() {
            return;
        }
        let std = self.shifts == (16, 8, 0);
        for y in r.y..r.bottom() {
            let src = &back[y as usize * stride + r.x as usize..y as usize * stride + r.right() as usize];
            let dst = unsafe { self.base.add(y as usize * self.stride + r.x as usize) };
            if std {
                unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len()) };
            } else {
                let (rs, gs, bs) = self.shifts;
                for (i, &p) in src.iter().enumerate() {
                    let v = ((p >> 16) & 0xff) << rs | ((p >> 8) & 0xff) << gs | (p & 0xff) << bs;
                    unsafe { dst.add(i).write_volatile(v) };
                }
            }
        }
    }
    fn name(&self) -> &'static str {
        "framebuffer"
    }
    fn linear_fb(&self) -> Option<(*mut u32, usize)> {
        Some((self.base, self.stride))
    }
}
