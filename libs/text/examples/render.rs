//! Render sample text to a PPM file (host only): cargo run -p text --example render -- out.ppm
extern crate std;
use std::fs;

fn cjk() -> &'static [u8] {
    Box::leak(fs::read(format!("{}/../../assets/fonts/NotoSansCJK-Regular.otf", env!("CARGO_MANIFEST_DIR"))).unwrap().into_boxed_slice())
}

fn main() {
    let a = |f: &str| -> &'static [u8] { Box::leak(fs::read(format!("{}/../../assets/fonts/{}", env!("CARGO_MANIFEST_DIR"), f)).unwrap().into_boxed_slice()) };
    let (r, b, m, t, tb) =
        (a("NotoSans-Regular.ttf"), a("NotoSans-Bold.ttf"), a("NotoSansMono-Regular.ttf"), a("NotoSansThai-Regular.ttf"), a("NotoSansThai-Bold.ttf"));
    let mut fs_ = text::FontSet::new(&text::FontData { regular: r, bold: b, mono: m, thai: t, thai_bold: tb, cjk: Some(cjk) });
    let (w, h) = (900i32, 620i32);
    let mut buf = vec![gfx::color::WHITE; (w * h) as usize];
    let mut c = gfx::Canvas::new(&mut buf, w, h, w);
    let lines = [
        ("ปี่ ฝ้าย น้ำ กตัญญู ป่า ฟ้า ปั้น ฝั่ง ฟื้น", 32.0),
        ("ภาษาไทย สวัสดีครับ ที่นี่ ญี่ปุ่น ฐาน ฎีกา", 24.0),
        ("The quick brown fox — Ochre OS 0.1", 20.0),
        ("เมนู เริ่ม  Start  เครื่องคิดเลข 12345", 13.0),
        ("Привет, мир · Ελληνικά · Tiếng Việt", 20.0),
        ("中文字体 · ひらがなカタカナ · 한국어", 20.0),
        ("Small 11px: Привет 中文 ภาษาไทย", 11.0),
    ];
    let mut y = 10;
    for (s, px) in lines {
        fs_.draw(&mut c, 10, y, s, px, text::Style::Regular, gfx::color::BLACK);
        y += fs_.line_height(px) + 8;
    }
    fs_.draw(&mut c, 10, y, "ตัวหนา Bold ข้อความ", 20.0, text::Style::Bold, gfx::color::hex(0x000080));
    y += 40;
    let para = "แมวนอนบนโต๊ะในห้องครัวขณะที่ฝนตกหนักอยู่ข้างนอกบ้านและเด็กๆกำลังเล่นกันอยู่ Long English words wrap too.";
    let dict_txt = fs::read_to_string(format!("{}/../../assets/dict/thai-words.txt", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let dict = text::Dict::new(&dict_txt);
    for (s, e) in fs_.wrap(para, 16.0, text::Style::Regular, 300, Some(&dict)) {
        c.hline(10, y, 300, gfx::color::hex(0xdddddd));
        fs_.draw(&mut c, 10, y, &para[s..e], 16.0, text::Style::Regular, gfx::color::BLACK);
        y += fs_.line_height(16.0);
    }
    let out = std::env::args().nth(1).unwrap_or("out.ppm".into());
    let mut d = format!("P6\n{} {}\n255\n", w, h).into_bytes();
    for p in buf {
        let q = gfx::color::to_rgb8(p);
        d.extend_from_slice(&[(q >> 16) as u8, (q >> 8) as u8, q as u8]);
    }
    fs::write(out, d).unwrap();
}
