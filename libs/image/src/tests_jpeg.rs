//! JPEG and GIF: decoded against Pillow (and ImageMagick for sampling
//! factors Pillow cannot write; each skipped when missing), CMYK and EXIF
//! orientation, and hostile files.

use std::process::Command;
use std::string::String;
use std::vec::Vec;
use std::{format, fs, vec};

use crate::*;

fn have(cmd: &str, probe: &[&str]) -> bool {
    let ok = Command::new(cmd).args(probe).output().map(|o| o.status.success()).unwrap_or(false);
    if !ok {
        std::eprintln!("{cmd} not available: skipping part of the test");
    }
    ok
}

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("image-jpeg-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Writes the test files with Pillow (and ImageMagick when `magick` is set)
/// and, for each, Pillow's decoding as RGBA: `name w h kind` lines in
/// manifest.txt, `name.rgba` beside each file. CMYK files also get
/// `name.cmyk` (Pillow's ink values).
const GENERATOR: &str = r#"
import sys, os, io, subprocess
from PIL import Image, ImageOps
d = sys.argv[1]; magick = sys.argv[2] == "1"
out = []
def photo(w, h, mode="RGB"):
    im = Image.new("RGB", (w, h))
    px = im.load()
    for y in range(h):
        for x in range(w):
            px[x, y] = ((x * 255) // max(w - 1, 1), (y * 255) // max(h - 1, 1), ((x * 7 + y * 13) % 64) * 4 if (x // 8 + y // 8) % 2 else 200)
    return im.convert(mode)
def ref(name, kind="rgb"):
    im = Image.open(os.path.join(d, name))
    im = ImageOps.exif_transpose(im)
    if im.mode == "CMYK":
        open(os.path.join(d, name + ".cmyk"), "wb").write(im.tobytes())
    rgba = im.convert("RGBA")
    open(os.path.join(d, name + ".rgba"), "wb").write(rgba.tobytes())
    out.append("%s %d %d %s" % (name, rgba.width, rgba.height, kind))
sizes = [(1, 1), (7, 5), (16, 16), (37, 29), (64, 48), (101, 67)]
for (w, h) in sizes:
    for sub in (0, 1, 2):
        for prog in (False, True):
            n = "c%dx%d_s%d_p%d.jpg" % (w, h, sub, prog)
            photo(w, h).save(os.path.join(d, n), quality=90, subsampling=sub, progressive=prog)
            ref(n)
    n = "g%dx%d.jpg" % (w, h)
    photo(w, h, "L").save(os.path.join(d, n), quality=85); ref(n)
    n = "gp%dx%d.jpg" % (w, h)
    photo(w, h, "L").save(os.path.join(d, n), quality=85, progressive=True); ref(n)
for q in (1, 30, 100):
    n = "q%d.jpg" % q
    photo(80, 60).save(os.path.join(d, n), quality=q); ref(n)
n = "opt.jpg"; photo(80, 60).save(os.path.join(d, n), quality=75, optimize=True); ref(n)
n = "rst.jpg"; photo(90, 70).save(os.path.join(d, n), quality=80, restart_marker_blocks=3); ref(n)
n = "rstp.jpg"; photo(90, 70).save(os.path.join(d, n), quality=80, restart_marker_rows=1, progressive=True); ref(n)
n = "cmyk.jpg"; photo(40, 30).convert("CMYK").save(os.path.join(d, n), quality=95); ref(n, "cmyk")
for o in range(1, 9):
    n = "exif%d.jpg" % o
    ex = Image.Exif(); ex[0x0112] = o
    photo(30, 20).save(os.path.join(d, n), quality=90, exif=ex.tobytes()); ref(n)
if magick:
    src = os.path.join(d, "src.png"); photo(61, 43).save(src)
    for f in ("1x2", "4x1", "2x2", "1x1"):
        for il in ("None", "Plane"):
            n = "m%s_%s.jpg" % (f, il)
            subprocess.check_call(["convert", src, "-quality", "90", "-sampling-factor", f, "-interlace", il, os.path.join(d, n)])
            ref(n)
for (w, h) in [(1, 1), (13, 9), (64, 40)]:
    for il in (False, True):
        n = "a%dx%d_i%d.gif" % (w, h, il)
        im = photo(w, h).quantize(colors=37)
        im.info["transparency"] = 3
        im.save(os.path.join(d, n), interlace=il, transparency=3); ref(n, "gif")
n = "big.gif"; photo(200, 150).quantize(colors=256).save(os.path.join(d, n)); ref(n, "gif")
n = "two.gif"
fr = [photo(20, 10).quantize(colors=16), Image.new("RGB", (20, 10), (255, 0, 0)).quantize(colors=2)]
fr[0].save(os.path.join(d, n), save_all=True, append_images=fr[1:], duration=100); ref(n, "gif")
open(os.path.join(d, "manifest.txt"), "w").write("\n".join(out) + "\n")
"#;

fn rgba_to_argb(b: &[u8]) -> Vec<u32> {
    b.as_chunks::<4>().0.iter().map(|p| u32::from(p[3]) << 24 | u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2])).collect()
}

fn ch(p: u32, s: u32) -> i32 {
    ((p >> s) & 0xff) as i32
}

#[test]
fn jpeg_and_gif_match_pillow() {
    if !have("python3", &["-c", "import PIL"]) {
        return;
    }
    let magick = have("convert", &["-version"]);
    let dir = scratch("interop");
    let script = dir.join("gen.py");
    fs::write(&script, GENERATOR).unwrap();
    let out = Command::new("python3").arg("-I").arg(&script).arg(&dir).arg(if magick { "1" } else { "0" }).output().unwrap();
    assert!(out.status.success(), "generator failed: {}", String::from_utf8_lossy(&out.stderr));
    let manifest = fs::read_to_string(dir.join("manifest.txt")).unwrap();
    let mut failures = Vec::new();
    let mut checked = 0;
    for line in manifest.lines().filter(|l| !l.is_empty()) {
        let p: Vec<&str> = line.split(' ').collect();
        let (name, w, h, kind) = (p[0], p[1].parse::<u32>().unwrap(), p[2].parse::<u32>().unwrap(), p[3]);
        let data = fs::read(dir.join(name)).unwrap();
        let img = match decode(&data) {
            Ok(i) => i,
            Err(e) => {
                failures.push(format!("{name}: {e}"));
                continue;
            }
        };
        if (img.width, img.height) != (w, h) {
            failures.push(format!("{name}: size {}x{}, Pillow {w}x{h}", img.width, img.height));
            continue;
        }
        let mut expected = rgba_to_argb(&fs::read(dir.join(format!("{name}.rgba"))).unwrap());
        if kind == "cmyk" {
            // Pillow's own CMYK -> RGB is a rough one; compare with the ink
            // values it read, converted the way the decoder does.
            let inks = fs::read(dir.join(format!("{name}.cmyk"))).unwrap();
            let mul = |a: u8, b: u8| (u32::from(255 - a) * u32::from(255 - b) + 127) / 255;
            expected = inks.as_chunks::<4>().0.iter().map(|c| 0xff00_0000 | mul(c[0], c[3]) << 16 | mul(c[1], c[3]) << 8 | mul(c[2], c[3])).collect();
        }
        // Up-sampling and IDCT rounding differ a little between decoders.
        let (mut worst, mut sum) = (0i32, 0i64);
        for (a, b) in img.pixels.iter().zip(&expected) {
            if kind == "gif" {
                if a != b && !(a >> 24 == 0 && b >> 24 == 0) {
                    worst = 255;
                }
                continue;
            }
            for s in [0, 8, 16, 24] {
                let d = (ch(*a, s) - ch(*b, s)).abs();
                worst = worst.max(d);
                sum += i64::from(d);
            }
        }
        let mean = sum as f64 / (img.pixels.len() * 3) as f64;
        // Measured: at most 3 and 0.43 on average over every file.
        let limit = if kind == "gif" { 0 } else { 6 };
        if worst > limit || mean > 0.6 {
            failures.push(format!("{name}: worst channel difference {worst}, mean {mean:.2}"));
        }
        checked += 1;
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(failures.is_empty(), "{} of {} files differ:\n{}", failures.len(), checked + failures.len(), failures.join("\n"));
    assert!(checked >= 70, "only {checked} files checked");
}

/// A 48x40 4:2:0 JPEG with restart markers from Pillow when present,
/// otherwise the minimal hand-made file.
fn sample_jpeg(progressive: bool) -> Vec<u8> {
    let dir = scratch(if progressive { "sample-p" } else { "sample" });
    let path = dir.join("s.jpg");
    let ok = Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys\nfrom PIL import Image\nim=Image.new('RGB',(48,40))\nim.putdata([((x*5)%256,(y*6)%256,(x*y)%256) for y in range(40) for x in range(48)])\nim.save(sys.argv[1],quality=80,subsampling=2,progressive=sys.argv[2]=='1',restart_marker_blocks=2)",
        ])
        .arg(&path)
        .arg(if progressive { "1" } else { "0" })
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let data = if ok { fs::read(&path).unwrap() } else { MINIMAL_JPEG.to_vec() };
    let _ = fs::remove_dir_all(&dir);
    data
}

/// An 8x8 greyscale baseline JPEG: one DC-only block (value 128 + 8 x 1 x 16 / 8).
const MINIMAL_JPEG: &[u8] = &[
    0xFF,
    0xD8, // SOI
    0xFF,
    0xDB,
    0x00,
    0x43,
    0x00, // DQT, table 0, all ones
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1,
    1, //
    0xFF,
    0xC0,
    0x00,
    0x0B,
    8,
    0,
    8,
    0,
    8,
    1,
    1,
    0x11,
    0, // SOF0 8x8, one component
    0xFF,
    0xC4,
    0x00,
    0x14,
    0x00,
    0,
    1,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0x05, // DHT DC0: one 2-bit code "00" for size 5
    0xFF,
    0xC4,
    0x00,
    0x14,
    0x10,
    1,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0x00, // DHT AC0: one 1-bit code "0" for EOB
    0xFF,
    0xDA,
    0x00,
    0x08,
    1,
    1,
    0x00,
    0,
    63,
    0, // SOS
    // DC: code 00, 5 bits 10000 (= 16); AC: EOB 0; pad with ones.
    0b0010_0000,
    0b0111_1111, //
    0xFF,
    0xD9,
];

#[test]
fn minimal_jpeg_decodes() {
    let img = decode_jpeg(MINIMAL_JPEG).unwrap();
    assert_eq!((img.width, img.height), (8, 8));
    // DC 16 with quantizer 1: every sample 128 + 16/8 = 130.
    assert!(img.pixels.iter().all(|&p| p == 0xFF82_8282), "{:08x}", img.pixels[0]);
    assert_eq!(dimensions(MINIMAL_JPEG), Some((8, 8)));
}

#[test]
fn hostile_jpegs_are_refused_or_survived() {
    for progressive in [false, true] {
        let good = sample_jpeg(progressive);
        assert!(decode_jpeg(&good).is_ok());
        // Cut short anywhere: an error or a (partly grey) image, never a panic.
        for cut in (0..good.len()).step_by(7) {
            let _ = decode_jpeg(&good[..cut]);
        }
        // Flipped bytes anywhere.
        let mut rng = 12345u32;
        for _ in 0..600 {
            let mut d = good.clone();
            for _ in 0..3 {
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                let i = rng as usize % d.len();
                d[i] ^= (rng >> 8) as u8 | 1;
            }
            let _ = decode_jpeg(&d);
        }
    }
    let m = MINIMAL_JPEG.to_vec();
    // Too large: 65535 x 65535.
    let mut big = m.clone();
    let sof = big.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
    big[sof + 5..sof + 9].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    assert_eq!(decode_jpeg(&big), Err(Error::TooLarge));
    // Height 0 (DNL), 12-bit samples, arithmetic coding, lossless: unsupported.
    let mut dnl = m.clone();
    dnl[sof + 5..sof + 7].copy_from_slice(&[0, 0]);
    assert_eq!(decode_jpeg(&dnl), Err(Error::Unsupported));
    let mut p12 = m.clone();
    p12[sof + 4] = 12;
    assert_eq!(decode_jpeg(&p12), Err(Error::Unsupported));
    for marker in [0xC3, 0xC9, 0xCA] {
        let mut x = m.clone();
        x[sof + 1] = marker;
        assert_eq!(decode_jpeg(&x), Err(Error::Unsupported), "SOF {marker:x}");
    }
    // A Huffman table claiming more codes than fit.
    let mut over = m.clone();
    let dht = over.windows(2).position(|w| w == [0xFF, 0xC4]).unwrap();
    over[dht + 5] = 3; // three 1-bit codes
    assert_eq!(decode_jpeg(&over), Err(Error::Corrupt));
    // No scan, no frame, not a JPEG.
    let sos = m.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
    let mut noscan = m[..sos].to_vec();
    noscan.extend_from_slice(&[0xFF, 0xD9]);
    assert_eq!(decode_jpeg(&noscan), Err(Error::Corrupt));
    assert_eq!(decode_jpeg(&[0xFF, 0xD8, 0xFF, 0xD9]), Err(Error::Corrupt));
    assert_eq!(decode_jpeg(b"not a jpeg"), Err(Error::Format));
    // Thousands of scans: the work is bounded, the image still decodes.
    let mut many = m[..sos].to_vec();
    let scan = &m[sos..m.len() - 2];
    for _ in 0..5000 {
        many.extend_from_slice(scan);
    }
    many.extend_from_slice(&[0xFF, 0xD9]);
    let t = std::time::Instant::now();
    assert!(decode_jpeg(&many).is_ok());
    assert!(t.elapsed().as_secs() < 5, "{:?}", t.elapsed());
    // A large frame with almost no data: decodes grey, quickly.
    let mut sparse = m.clone();
    sparse[sof + 5..sof + 9].copy_from_slice(&[0x08, 0x00, 0x08, 0x00]); // 2048 x 2048
    let img = decode_jpeg(&sparse).unwrap();
    assert_eq!((img.width, img.height), (2048, 2048));
}

/// A 3x2 GIF: palette black, white, red, green; transparent index 3.
fn small_gif() -> Vec<u8> {
    let mut g = Vec::new();
    g.extend_from_slice(b"GIF89a");
    g.extend_from_slice(&[3, 0, 2, 0, 0x81, 0, 0]); // screen 3x2, global table of 4
    g.extend_from_slice(&[0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 255, 0]);
    g.extend_from_slice(&[0x21, 0xF9, 4, 1, 0, 0, 3, 0]); // transparency 3
    g.extend_from_slice(&[0x2C, 0, 0, 0, 0, 3, 0, 2, 0, 0]);
    // LZW, minimum code size 2: clear(4) 0 1 2 3 0 1 eoi(5), 3-bit codes.
    let codes = [4u32, 0, 1, 2, 3, 0, 1, 5];
    let (mut acc, mut n, mut size, mut next) = (0u32, 0u32, 3u32, 6u32);
    let mut bytes = Vec::new();
    for (i, &c) in codes.iter().enumerate() {
        acc |= c << n;
        n += size;
        while n >= 8 {
            bytes.push(acc as u8);
            acc >>= 8;
            n -= 8;
        }
        // The decoder adds a table entry for every code after the first data code.
        if i >= 2 && c != 5 {
            next += 1;
            if next == 1 << size && size < 12 {
                size += 1;
            }
        }
    }
    if n > 0 {
        bytes.push(acc as u8);
    }
    g.push(2);
    g.push(bytes.len() as u8);
    g.extend_from_slice(&bytes);
    g.extend_from_slice(&[0, 0x3B]);
    g
}

#[test]
fn small_gif_decodes() {
    let g = small_gif();
    let img = decode_gif(&g).unwrap();
    assert_eq!((img.width, img.height), (3, 2));
    assert_eq!(img.pixels, vec![0xFF00_0000, 0xFFFF_FFFF, 0xFFFF_0000, 0, 0xFF00_0000, 0xFFFF_FFFF]);
    assert_eq!(dimensions(&g), Some((3, 2)));
}

#[test]
fn hostile_gifs_are_refused_or_survived() {
    let g = small_gif();
    for cut in 0..g.len() {
        let _ = decode_gif(&g[..cut]);
    }
    let mut rng = 99u32;
    for _ in 0..2000 {
        let mut d = g.clone();
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let i = 6 + rng as usize % (d.len() - 6);
        d[i] ^= (rng >> 8) as u8 | 1;
        let _ = decode_gif(&d);
    }
    // Screen 65535 x 65535.
    let mut big = g.clone();
    big[6..10].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    assert_eq!(decode_gif(&big), Err(Error::TooLarge));
    // A frame far outside the screen: nothing drawn, no panic.
    let mut off = g.clone();
    let desc = off.iter().position(|&b| b == 0x2C).unwrap();
    off[desc + 1..desc + 5].copy_from_slice(&[0xF0, 0xFF, 0xF0, 0xFF]);
    let img = decode_gif(&off).unwrap();
    assert!(img.pixels.iter().all(|&p| p == 0));
    // Minimum code size out of range, no image, not a GIF.
    let mut bad = g.clone();
    bad[desc + 10] = 12;
    assert_eq!(decode_gif(&bad), Err(Error::Corrupt));
    assert_eq!(decode_gif(&g[..desc]), Err(Error::Corrupt));
    assert_eq!(decode_gif(b"GIF89"), Err(Error::Format));
    // A frame claiming 65535 x 65535 pixels on a small screen, with a tiny
    // LZW stream: decoding stops when the data ends.
    let mut huge = g.clone();
    huge[desc + 5..desc + 9].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    let t = std::time::Instant::now();
    let _ = decode_gif(&huge);
    assert!(t.elapsed().as_secs() < 2);
    // A code that is not in the table yet (beyond the next one): stops there.
    let mut lzw = g.clone();
    let start = desc + 12;
    lzw[start] = 0xFF;
    let _ = decode_gif(&lzw);
}
