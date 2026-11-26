//! Early text console drawn directly on the boot framebuffer with an 8x16
//! bitmap font. Used during boot and for the panic screen.

use crate::sync::SpinLock;

static FONT: &[u8; 4096] = include_bytes!("font8x16.bin");

pub struct Console {
    fb: *mut u32,
    width: usize,
    height: usize,
    stride: usize, // in pixels
    col: usize,
    row: usize,
    fg: u32,
    bg: u32,
}

unsafe impl Send for Console {}

static CONSOLE: SpinLock<Option<Console>> = SpinLock::named("console", None);

pub fn init(fb: *mut u32, width: usize, height: usize, stride: usize) {
    let mut c = Console { fb, width, height, stride, col: 0, row: 0, fg: 0xc0c0c0, bg: 0x000000 };
    c.clear();
    *CONSOLE.lock() = Some(c);
}

impl Console {
    fn cols(&self) -> usize {
        self.width / 8
    }
    fn rows(&self) -> usize {
        self.height / 16
    }
    fn clear(&mut self) {
        for y in 0..self.height {
            for x in 0..self.width {
                unsafe { self.fb.add(y * self.stride + x).write_volatile(self.bg) };
            }
        }
        self.col = 0;
        self.row = 0;
    }
    fn draw_char(&mut self, c: u8, cx: usize, cy: usize) {
        let glyph = &FONT[c as usize * 16..c as usize * 16 + 16];
        for (y, bits) in glyph.iter().enumerate() {
            let py = cy * 16 + y;
            if py >= self.height {
                break;
            }
            let row = unsafe { self.fb.add(py * self.stride + cx * 8) };
            for x in 0..8 {
                let on = bits & (0x80 >> x) != 0;
                unsafe { row.add(x).write_volatile(if on { self.fg } else { self.bg }) };
            }
        }
    }
    fn scroll(&mut self) {
        let line = 16 * self.stride;
        let total = self.rows() * 16 * self.stride;
        unsafe {
            core::ptr::copy(self.fb.add(line), self.fb, total - line);
            for i in total - line..total {
                self.fb.add(i).write_volatile(self.bg);
            }
        }
        self.row -= 1;
    }
    fn put(&mut self, c: u8) {
        match c {
            b'\n' => {
                self.col = 0;
                self.row += 1;
            }
            b'\r' => self.col = 0,
            b'\t' => self.col = (self.col + 8) & !7,
            _ => {
                if self.col >= self.cols() {
                    self.col = 0;
                    self.row += 1;
                }
                if self.row >= self.rows() {
                    self.scroll();
                }
                self.draw_char(c, self.col, self.row);
                self.col += 1;
            }
        }
        if self.row >= self.rows() {
            self.scroll();
        }
    }
}

pub fn write_str(s: &str) {
    if let Some(mut g) = CONSOLE.try_lock()
        && let Some(c) = g.as_mut()
    {
        for ch in s.chars() {
            let b = if (ch as u32) < 128 { ch as u8 } else { b'?' };
            c.put(b);
        }
    }
}

/// Switch to the panic colours and clear the screen.
pub fn panic_screen() {
    unsafe { CONSOLE.force_unlock() };
    if let Some(c) = CONSOLE.lock().as_mut() {
        c.bg = 0x0000aa;
        c.fg = 0xffffff;
        c.clear();
    }
}

/// Move the console to another framebuffer (the display mode changed). The
/// geometry must come along: drawing a new mode with the boot mode's stride
/// smeared the panic screen across the display.
pub fn set_fb(fb: *mut u32, width: usize, height: usize, stride: usize) {
    if let Some(c) = CONSOLE.lock().as_mut() {
        c.fb = fb;
        c.width = width;
        c.height = height;
        c.stride = stride;
        c.col = 0;
        c.row = 0;
    }
}
