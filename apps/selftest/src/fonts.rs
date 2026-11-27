//! The system's fonts (`/sys/fonts`, read through `ui` as every app does):
//! text in each supported script has glyphs and draws ink; characters no
//! font has are drawn as a box without trouble.

use alloc::vec;

/// Pixels with ink when `s` is drawn white on black.
fn ink(s: &str, style: text::Style) -> usize {
    let (w, h) = (640, 48);
    let mut buf = vec![gfx::color::BLACK; (w * h) as usize];
    let mut c = gfx::Canvas::new(&mut buf, w, h, w);
    ui::fonts().draw(&mut c, 4, 4, s, 20.0, style, gfx::color::WHITE);
    buf.iter().filter(|&&p| p != gfx::color::BLACK).count()
}

const SAMPLES: [&str; 8] = ["Привет, мир", "Ελληνικά", "Tiếng Việt", "ภาษาไทย", "中文字体", "ひらがなカタカナ", "한국어", "Ünïcödé"];

pub fn checks() -> [(&'static str, bool); 3] {
    [("fonts: every script draws", scripts()), ("fonts: missing glyphs harmless", missing()), ("graphics: vector dither exact", dither())]
}

/// The vector (SSE2 / NEON) conversion to 32-bit pixels gives exactly what
/// the per-pixel formula gives, at every alignment.
fn dither() -> bool {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let src: alloc::vec::Vec<u64> = (0..131)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        })
        .collect();
    let mut out = vec![0u32; src.len()];
    for x0 in 0..4 {
        for y in 0..4 {
            gfx::dither_row(&src, &mut out, x0, y);
            if out.iter().enumerate().any(|(i, &o)| o != gfx::dither(src[i], x0 + i, y)) {
                return false;
            }
        }
    }
    true
}

fn scripts() -> bool {
    let f = ui::fonts();
    let mut ok = true;
    for s in SAMPLES {
        let covered = s.chars().filter(|c| !c.is_whitespace() && *c != ',').all(|c| f.covers(c));
        let drawn = ink(s, text::Style::Regular) > 40 && ink(s, text::Style::Bold) > 40;
        if !covered || !drawn {
            rt::println!("selftest: fonts: {s:?} covered {covered} drawn {drawn}");
            ok = false;
        }
    }
    ok
}

fn missing() -> bool {
    let f = ui::fonts();
    // Unassigned and private-use code points have no glyph; drawing them
    // and empty text must not fail.
    let none = ['\u{0378}', '\u{10FFFF}', '\u{E000}'].iter().all(|&c| !f.covers(c));
    let _ = ink("a\u{0378}b\u{10FFFF}", text::Style::Regular);
    none && ink("", text::Style::Regular) == 0 && f.measure("", 16.0, text::Style::Mono) == 0
}
