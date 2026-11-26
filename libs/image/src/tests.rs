//! Tests: round trips, hand-made files, error handling, scaling, and
//! interoperability with Pillow (skipped when `python3` + PIL is missing).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::string::String;
use std::vec::Vec;
use std::{format, fs, vec};

use crate::*;

/// Deterministic pseudo-random generator (xorshift32).
struct Rng(u32);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
}

fn random_pixels(n: usize, seed: u32) -> Vec<u32> {
    let mut rng = Rng(seed);
    (0..n).map(|_| rng.next() & 0x00FF_FFFF).collect()
}

/// A smooth gradient with some noise, closer to real images than noise.
fn photo_like(w: u32, h: u32) -> Vec<u32> {
    let mut rng = Rng(7);
    let mut v = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let r = (x * 255 / w.max(1)) as u8;
            let g = (y * 255 / h.max(1)) as u8;
            let b = ((x + y) as u8).wrapping_add((rng.next() % 8) as u8);
            v.push(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b));
        }
    }
    v
}

fn opaque(px: &[u32]) -> Vec<u32> {
    px.iter().map(|p| p | 0xFF00_0000).collect()
}

// ------------------------------------------------------------------ PNG

#[test]
fn png_round_trip() {
    for &(w, h) in &[(1, 1), (2, 3), (17, 9), (64, 64), (100, 37), (5, 300)] {
        for px in [
            random_pixels((w * h) as usize, w * 31 + h),
            photo_like(w, h),
        ] {
            let png = encode_png(w, h, &px);
            let img = decode_png(&png).expect("decode");
            assert_eq!((img.width, img.height), (w, h));
            assert_eq!(img.pixels, opaque(&px), "{w}x{h}");
            assert_eq!(decode(&png).unwrap(), img);
        }
    }
}

#[test]
fn png_encoder_ignores_alpha_and_pads() {
    let png = encode_png(2, 2, &[0xAB12_3456, 0xFFFF_FFFF, 0x0000_0001]);
    let img = decode_png(&png).unwrap();
    assert_eq!(
        img.pixels,
        [0xFF12_3456, 0xFFFF_FFFF, 0xFF00_0001, 0xFF00_0000]
    );
    assert!(encode_png(0, 5, &[]).is_empty());
}

#[test]
fn png_encoder_compresses_and_checksums() {
    let (w, h) = (256, 256);
    let png = encode_png(w, h, &photo_like(w, h));
    assert!(
        png.len() < (w * h * 3 / 2) as usize,
        "poorly compressed: {}",
        png.len()
    );
    // Walk the chunks and verify every CRC.
    let mut pos = 8;
    let mut types = Vec::new();
    while pos < png.len() {
        let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
        let mut crc = crate::crc::Crc32::new();
        crc.update(&png[pos + 4..pos + 8 + len]);
        let stored = u32::from_be_bytes(png[pos + 8 + len..pos + 12 + len].try_into().unwrap());
        assert_eq!(crc.finish(), stored);
        types.push(String::from_utf8(png[pos + 4..pos + 8].to_vec()).unwrap());
        pos += 12 + len;
    }
    assert_eq!(types, ["IHDR", "IDAT", "IEND"]);
}

/// Builds a PNG from raw (already filtered) scanline data.
fn build_png(ihdr: [u8; 13], extra: &[(&[u8; 4], &[u8])], raw: &[u8]) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(ty);
        out.extend_from_slice(data);
        let mut crc = crate::crc::Crc32::new();
        crc.update(ty);
        crc.update(data);
        out.extend_from_slice(&crc.finish().to_be_bytes());
    }
    let mut out = png::SIGNATURE.to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    for (ty, data) in extra {
        chunk(&mut out, ty, data);
    }
    chunk(
        &mut out,
        b"IDAT",
        &miniz_oxide::deflate::compress_to_vec_zlib(raw, 6),
    );
    chunk(&mut out, b"IEND", &[]);
    out
}

fn ihdr(w: u32, h: u32, depth: u8, color: u8) -> [u8; 13] {
    let mut b = [0u8; 13];
    b[..4].copy_from_slice(&w.to_be_bytes());
    b[4..8].copy_from_slice(&h.to_be_bytes());
    b[8] = depth;
    b[9] = color;
    b
}

#[test]
fn png_16bit_color_key() {
    // 16-bit RGB with tRNS: only the exact 16-bit value is transparent.
    let raw = [
        0, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0x12, 0x35, 0x56, 0x78, 0x9A, 0xBC,
    ];
    let trns = [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC];
    let png = build_png(ihdr(2, 1, 16, 2), &[(b"tRNS", &trns)], &raw);
    let img = decode_png(&png).unwrap();
    assert_eq!(img.pixels, [0x0012_569A, 0xFF12_569A]);
}

#[test]
fn png_palette_out_of_range_is_black() {
    let png = build_png(
        ihdr(3, 1, 8, 3),
        &[(b"PLTE", &[1, 2, 3, 4, 5, 6]), (b"tRNS", &[0x80])],
        &[0, 0, 1, 9],
    );
    let img = decode_png(&png).unwrap();
    assert_eq!(img.pixels, [0x8001_0203, 0xFF04_0506, 0xFF00_0000]);
}

#[test]
fn png_errors() {
    assert_eq!(decode_png(b"not a png"), Err(Error::Format));
    assert_eq!(decode(b"GIF89a"), Err(Error::Format));
    assert_eq!(decode(&[]), Err(Error::Format));

    let good = encode_png(4, 4, &[0x123456; 16]);
    // Every truncation must fail cleanly (no panic); most are Corrupt.
    for len in 0..good.len() - 12 {
        assert!(decode_png(&good[..len]).is_err(), "truncated to {len}");
    }
    // CRC mismatches are tolerated.
    let mut bad_crc = good.clone();
    let n = bad_crc.len();
    bad_crc[n - 1] ^= 0xFF;
    assert!(decode_png(&bad_crc).is_ok());
    // A missing IEND is tolerated.
    assert!(decode_png(&good[..n - 12]).is_ok());

    let too_big = build_png(ihdr(20000, 1, 8, 0), &[], &[0]);
    assert_eq!(decode_png(&too_big), Err(Error::TooLarge));
    let too_many = build_png(ihdr(16384, 8193, 8, 0), &[], &[0]);
    assert_eq!(decode_png(&too_many), Err(Error::TooLarge));
    assert_eq!(
        decode_png(&build_png(ihdr(0, 1, 8, 0), &[], &[0])),
        Err(Error::Corrupt)
    );
    // Invalid depth for RGB.
    assert_eq!(
        decode_png(&build_png(ihdr(1, 1, 4, 2), &[], &[0, 0])),
        Err(Error::Corrupt)
    );
    // Palette image without PLTE.
    assert_eq!(
        decode_png(&build_png(ihdr(1, 1, 8, 3), &[], &[0, 0])),
        Err(Error::Corrupt)
    );
    // Bad filter type.
    assert_eq!(
        decode_png(&build_png(ihdr(1, 1, 8, 0), &[], &[5, 0])),
        Err(Error::Corrupt)
    );
    // Short image data.
    assert_eq!(
        decode_png(&build_png(ihdr(2, 2, 8, 0), &[], &[0, 0, 0])),
        Err(Error::Corrupt)
    );
    // Unknown critical chunk.
    let png = build_png(ihdr(1, 1, 8, 0), &[(b"XYZW", &[])], &[0, 0]);
    assert_eq!(decode_png(&png), Err(Error::Unsupported));
    // Unknown ancillary chunk is ignored.
    let png = build_png(ihdr(1, 1, 8, 0), &[(b"xYZW", &[1, 2])], &[0, 7]);
    assert_eq!(decode_png(&png).unwrap().pixels, [0xFF07_0707]);
    // Garbage instead of zlib data.
    let mut png = build_png(ihdr(1, 1, 8, 0), &[], &[0, 7]);
    png[33 + 8] ^= 0xFF; // first byte of the IDAT payload (zlib CMF)
    assert_eq!(decode_png(&png), Err(Error::Corrupt));
}

// ------------------------------------------------------------------ BMP

/// Assembles a BMP with a 40-byte info header (or `header` bytes, padded).
fn build_bmp(
    w: i32,
    h: i32,
    bpp: u16,
    compression: u32,
    extra: &[u8],
    palette: &[[u8; 4]],
    pixels: &[u8],
) -> Vec<u8> {
    let header_len = 40 + extra.len();
    let off = 14 + header_len + palette.len() * 4;
    let mut v = Vec::new();
    v.extend_from_slice(b"BM");
    v.extend_from_slice(&((off + pixels.len()) as u32).to_le_bytes());
    v.extend_from_slice(&[0; 4]);
    v.extend_from_slice(&(off as u32).to_le_bytes());
    let size = if extra.len() == 12 || extra.len() == 16 {
        40
    } else {
        header_len
    };
    v.extend_from_slice(&(size as u32).to_le_bytes());
    v.extend_from_slice(&w.to_le_bytes());
    v.extend_from_slice(&h.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&bpp.to_le_bytes());
    v.extend_from_slice(&compression.to_le_bytes());
    v.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
    v.extend_from_slice(&[0; 8]);
    v.extend_from_slice(&(palette.len() as u32).to_le_bytes());
    v.extend_from_slice(&[0; 4]);
    v.extend_from_slice(extra);
    for e in palette {
        v.extend_from_slice(e);
    }
    v.extend_from_slice(pixels);
    v
}

#[test]
fn bmp_round_trip() {
    for &(w, h) in &[(1, 1), (2, 3), (3, 2), (17, 9), (100, 37)] {
        let px = random_pixels((w * h) as usize, w ^ (h << 8));
        let bmp = encode_bmp(w, h, &px);
        assert_eq!(bmp.len(), 54 + ((w * 3 + 3) & !3) as usize * h as usize);
        let img = decode_bmp(&bmp).unwrap();
        assert_eq!((img.width, img.height), (w, h));
        assert_eq!(img.pixels, opaque(&px));
        assert_eq!(decode(&bmp).unwrap(), img);
    }
}

#[test]
fn bmp_1bit_bottom_up() {
    // 3x2, rows padded to 4 bytes; bottom row first.
    let pal = [[0, 0, 0, 0], [0x30, 0x20, 0x10, 0]];
    let px = [0b0100_0000, 0, 0, 0, 0b1010_0000, 0, 0, 0];
    let img = decode_bmp(&build_bmp(3, 2, 1, 0, &[], &pal, &px)).unwrap();
    let (k, c) = (0xFF00_0000, 0xFF10_2030);
    assert_eq!(img.pixels, [c, k, c, k, c, k]);
}

#[test]
fn bmp_4bit_and_8bit_top_down() {
    let pal: Vec<[u8; 4]> = (0..16).map(|i| [i, i * 2, i * 3, 0]).collect();
    let img = decode_bmp(&build_bmp(3, -1, 4, 0, &[], &pal, &[0x1F, 0x20, 0, 0])).unwrap();
    assert_eq!(img.pixels, [0xFF03_0201, 0xFF2D_1E0F, 0xFF06_0402]);

    let img = decode_bmp(&build_bmp(
        2,
        -2,
        8,
        0,
        &[],
        &pal,
        &[1, 2, 0, 0, 3, 200, 0, 0],
    ))
    .unwrap();
    // Index 200 is beyond the 16-entry palette: opaque black.
    assert_eq!(
        img.pixels,
        [0xFF03_0201, 0xFF06_0402, 0xFF09_0603, 0xFF00_0000]
    );
}

#[test]
fn bmp_16bit() {
    // 5-5-5 (BI_RGB): white, pure red.
    let img = decode_bmp(&build_bmp(2, 1, 16, 0, &[], &[], &[0xFF, 0x7F, 0x00, 0x7C])).unwrap();
    assert_eq!(img.pixels, [0xFFFF_FFFF, 0xFFFF_0000]);
    // 5-6-5 (BI_BITFIELDS, masks after a 40-byte header): pure green, blue.
    let mut masks = Vec::new();
    for m in [0xF800u32, 0x07E0, 0x001F] {
        masks.extend_from_slice(&m.to_le_bytes());
    }
    let img = decode_bmp(&build_bmp(
        2,
        1,
        16,
        3,
        &masks,
        &[],
        &[0xE0, 0x07, 0x1F, 0x00],
    ))
    .unwrap();
    assert_eq!(img.pixels, [0xFF00_FF00, 0xFF00_00FF]);
}

#[test]
fn bmp_32bit_alpha_v5() {
    // A V5 header: 40 bytes + masks + colour space etc. (84 bytes).
    let mut extra = vec![0u8; 84];
    for (i, m) in [0x00FF_0000u32, 0xFF00, 0xFF, 0xFF00_0000]
        .iter()
        .enumerate()
    {
        extra[i * 4..i * 4 + 4].copy_from_slice(&m.to_le_bytes());
    }
    let px = [0x33, 0x22, 0x11, 0x80, 0, 0, 0, 0];
    let img = decode_bmp(&build_bmp(2, -1, 32, 3, &extra, &[], &px)).unwrap();
    assert_eq!(img.pixels, [0x8011_2233, 0x0000_0000]);
    // BI_RGB ignores the reserved byte.
    let img = decode_bmp(&build_bmp(2, -1, 32, 0, &extra, &[], &px)).unwrap();
    assert_eq!(img.pixels, [0xFF11_2233, 0xFF00_0000]);
}

#[test]
fn bmp_rle() {
    let pal: Vec<[u8; 4]> = (0..16).map(|i| [i, i, i, 0]).collect();
    // RLE8, 4x2 bottom-up: bottom row "run 3 of 5, literal 1"; delta to
    // (1, 1); run 2 of 7; end.
    let rle8 = [3, 5, 1, 9, 0, 0, 0, 2, 1, 0, 2, 7, 0, 1];
    let img = decode_bmp(&build_bmp(4, 2, 8, 1, &[], &pal, &rle8)).unwrap();
    let g = |i: u32| 0xFF00_0000 | (i * 0x0001_0101);
    assert_eq!(img.pixels, [g(0), g(7), g(7), g(0), g(5), g(5), g(5), g(9)]);
    // RLE4, 5x1: run of 3 alternating 1/2, absolute 3 nibbles is too many
    // for the row and gets clipped after 2.
    let rle4 = [3, 0x12, 0, 3, 0x34, 0x50, 0, 1];
    let img = decode_bmp(&build_bmp(5, 1, 4, 2, &[], &pal, &rle4)).unwrap();
    assert_eq!(img.pixels, [g(1), g(2), g(1), g(3), g(4)]);
}

#[test]
fn bmp_errors() {
    assert_eq!(decode_bmp(b"XX"), Err(Error::Format));
    let good = encode_bmp(5, 5, &[0x00AA_BBCC; 25]);
    for len in 0..good.len() - 3 {
        assert!(decode_bmp(&good[..len]).is_err(), "truncated to {len}");
    }
    let mut big = good.clone();
    big[18..22].copy_from_slice(&20000u32.to_le_bytes());
    assert_eq!(decode_bmp(&big), Err(Error::TooLarge));
    let mut jpeg = good.clone();
    jpeg[30..34].copy_from_slice(&4u32.to_le_bytes());
    assert_eq!(decode_bmp(&jpeg), Err(Error::Unsupported));
    let mut odd_header = good;
    odd_header[14] = 41;
    assert_eq!(decode_bmp(&odd_header), Err(Error::Unsupported));
}

/// Randomly corrupted inputs must produce an error or an image, never a
/// panic or an out-of-bounds access.
#[test]
fn mutated_inputs_do_not_panic() {
    let pal: Vec<[u8; 4]> = (0..16).map(|i| [i, i, i, 0]).collect();
    let seeds = [
        encode_png(9, 7, &photo_like(9, 7)),
        build_png(
            ihdr(5, 3, 2, 3),
            &[(b"PLTE", &[9; 12]), (b"tRNS", &[1])],
            &[1; 8],
        ),
        {
            let mut h = ihdr(11, 6, 16, 6);
            h[12] = 1; // interlaced
            let raw = vec![0u8; 1024];
            build_png(h, &[], &raw)
        },
        encode_bmp(7, 5, &photo_like(7, 5)),
        build_bmp(
            5,
            1,
            4,
            2,
            &[],
            &pal,
            &[3, 0x12, 0, 3, 0x34, 0x50, 0, 2, 1, 1, 0, 1],
        ),
        build_bmp(3, -2, 1, 0, &[], &pal[..2], &[0xFF; 8]),
    ];
    let mut rng = Rng(0xC0FFEE);
    for seed in &seeds {
        for _ in 0..3000 {
            let mut data = seed.clone();
            for _ in 0..1 + rng.next() % 4 {
                let i = rng.next() as usize % data.len();
                match rng.next() % 3 {
                    0 => data[i] = rng.next() as u8,
                    1 => data[i] ^= 1 << (rng.next() % 8),
                    _ => data.truncate(i.max(2)),
                }
            }
            if let Ok(img) = decode(&data) {
                assert_eq!(img.pixels.len(), img.width as usize * img.height as usize);
            }
        }
    }
}

// ------------------------------------------------------------------ scaling

#[test]
fn scale_identity_and_empty() {
    let img = Image {
        width: 3,
        height: 2,
        pixels: opaque(&random_pixels(6, 3)),
    };
    assert_eq!(img.scaled(3, 2), img);
    assert!(img.scaled(0, 5).pixels.is_empty());
    let empty = Image {
        width: 0,
        height: 0,
        pixels: Vec::new(),
    };
    assert_eq!(empty.scaled(2, 2).pixels, [0; 4]);
}

#[test]
fn scale_box_average() {
    // 4x2 -> 2x1: each output is the mean of a 2x2 block.
    let img = Image {
        width: 4,
        height: 2,
        pixels: opaque(&[
            0x000000, 0x646464, 0xFF0000, 0xFF0000, 0x646464, 0x000000, 0x00FF00, 0x00FF00,
        ]),
    };
    let s = img.scaled(2, 1);
    assert_eq!(s.pixels, [0xFF32_3232, 0xFF80_8000]);
}

#[test]
fn scale_preserves_solid_color_and_premultiplies() {
    let img = Image {
        width: 5,
        height: 3,
        pixels: vec![0xFF12_3456; 15],
    };
    for (w, h) in [(1, 1), (2, 7), (13, 2), (40, 30)] {
        assert!(img.scaled(w, h).pixels.iter().all(|&p| p == 0xFF12_3456));
    }
    // Transparent black must not darken the opaque white neighbour.
    let img = Image {
        width: 2,
        height: 1,
        pixels: vec![0xFFFF_FFFF, 0x0000_0000],
    };
    assert_eq!(img.scaled(1, 1).pixels, [0x80FF_FFFF]);
}

#[test]
fn scale_bilinear_upscale() {
    let img = Image {
        width: 2,
        height: 1,
        pixels: opaque(&[0x000000, 0x0000FF]),
    };
    let s = img.scaled(4, 1);
    // Output centres at source x = -0.25, 0.25, 0.75, 1.25 (clamped).
    let blues: Vec<u32> = s.pixels.iter().map(|p| p & 0xFF).collect();
    assert_eq!(blues, [0, 64, 191, 255]);
}

// ------------------------------------------------------------------ Pillow interop

/// Returns true if `python3` with PIL is available.
fn have_pil() -> bool {
    let ok = Command::new("python3")
        .args(["-c", "import PIL"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        std::eprintln!("python3/PIL not available: skipping interop test");
    }
    ok
}

/// A fresh, empty scratch directory for one test.
fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("image-crate-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn rgba_to_argb(bytes: &[u8]) -> Vec<u32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| argb(c[3], c[0], c[1], c[2]))
        .collect()
}

/// Python script generating test images. It writes `<name>` plus
/// `<name>.rgba` (Pillow's decoded RGBA bytes) and a `manifest.txt`.
const GEN_SCRIPT: &str = r#####"
import os, random, struct, sys, zlib
from PIL import Image

out = sys.argv[1]
rnd = random.Random(20261126)
manifest = []
SIG = b"\x89PNG\r\n\x1a\n"
ADAM7 = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]


def chunk(t, d):
    return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)


def paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    return b if pb <= pc else c


def filt(ft, cur, prev, bpp):
    o = bytearray(len(cur))
    for i in range(len(cur)):
        a = cur[i - bpp] if i >= bpp else 0
        b = prev[i]
        c = prev[i - bpp] if i >= bpp else 0
        p = [0, a, b, (a + b) // 2, paeth(a, b, c)][ft]
        o[i] = (cur[i] - p) & 0xFF
    return bytes(o)


def pack(samples, depth):
    if depth == 8:
        return bytes(samples)
    if depth == 16:
        return b"".join(struct.pack(">H", s) for s in samples)
    o = bytearray((len(samples) * depth + 7) // 8)
    for i, s in enumerate(samples):
        bit = i * depth
        o[bit // 8] |= s << (8 - depth - bit % 8)
    return bytes(o)


def make_png(w, h, ctype, depth, interlace, px, plte=None, trns=None):
    ch = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[ctype]
    bpp = max(1, ch * depth // 8)
    raw = bytearray()
    for x0, y0, dx, dy in (ADAM7 if interlace else [(0, 0, 1, 1)]):
        xs, ys = range(x0, w, dx), range(y0, h, dy)
        if not xs or not ys:
            continue
        prev = None
        for y in ys:
            cur = pack([s for x in xs for s in px[y][x]], depth)
            if prev is None:
                prev = bytes(len(cur))
            ft = rnd.randrange(5)
            raw.append(ft)
            raw += filt(ft, cur, prev, bpp)
            prev = cur
    comp = zlib.compress(bytes(raw), 9)
    d = SIG + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, depth, ctype, 0, 0, interlace))
    d += chunk(b"tEXt", b"Comment\x00generated")
    d += chunk(b"gAMA", struct.pack(">I", 45455))
    if plte is not None:
        d += chunk(b"PLTE", plte)
    if trns is not None:
        d += chunk(b"tRNS", trns)
    i = 0
    while i < len(comp):
        n = rnd.randint(1, 64)
        d += chunk(b"IDAT", comp[i:i + n])
        if rnd.random() < 0.1:
            d += chunk(b"IDAT", b"")
        i += n
    d += chunk(b"IEND", b"")
    return d


def reference(im):
    """RGBA bytes as decoded by Pillow (16-bit grey reduced to its high byte)."""
    if im.mode in ("I;16", "I;16B", "I"):
        trans = im.info.get("transparency")
        raw = im.tobytes()
        fmt = {"I;16": "<%dH", "I;16B": ">%dH", "I": "<%di"}[im.mode]
        vals = struct.unpack(fmt % (im.size[0] * im.size[1]), raw)
        o = bytearray()
        for v in vals:
            g = (v >> 8) & 0xFF
            o += bytes([g, g, g, 0 if v == trans else 255])
        return bytes(o)
    return im.convert("RGBA").tobytes()


def emit(name, data, gray_depth=8):
    path = os.path.join(out, name)
    with open(path, "wb") as f:
        f.write(data)
    im = Image.open(path)
    im.load()
    if gray_depth in (2, 4) and "transparency" in im.info:
        # For 2/4-bit grey Pillow compares the raw tRNS value against the
        # rescaled 8-bit grey; rescale the key the way the PNG spec intends.
        im.info["transparency"] *= 255 // ((1 << gray_depth) - 1)
    with open(path + ".rgba", "wb") as f:
        f.write(reference(im))
    manifest.append("%s %d %d" % (name, im.size[0], im.size[1]))


def emit_saved(name, im, **kw):
    path = os.path.join(out, name)
    im.save(path, **kw)
    with open(path, "rb") as f:
        emit(name, f.read())


# ---------------------------------------------------------------- PNG
sizes = [(1, 1), (7, 5), (13, 11), (33, 9)]
for ctype, depths in [(0, [1, 2, 4, 8, 16]), (2, [8, 16]), (3, [1, 2, 4, 8]), (4, [8, 16]), (6, [8, 16])]:
    for depth in depths:
        for interlace in (0, 1):
            for (w, h) in sizes:
                maxv = (1 << depth) - 1
                ch = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[ctype]
                plte = trns = None
                if ctype == 3:
                    n = rnd.randint(1, 1 << depth)
                    plte = bytes(rnd.randrange(256) for _ in range(3 * n))
                    trns = bytes(rnd.choice([0, 255, rnd.randrange(256)]) for _ in range(rnd.randint(0, n)))
                    px = [[(rnd.randrange(n),) for _ in range(w)] for _ in range(h)]
                else:
                    px = [[tuple(rnd.randint(0, maxv) for _ in range(ch)) for _ in range(w)] for _ in range(h)]
                    if ctype == 0 and depth <= 8 and rnd.random() < 0.5:
                        trns = struct.pack(">H", px[h // 2][w // 2][0])
                    if ctype == 2 and depth <= 8 and rnd.random() < 0.5:
                        trns = struct.pack(">HHH", *px[h // 2][w // 2])
                name = "png_c%d_d%d_i%d_%dx%d.png" % (ctype, depth, interlace, w, h)
                emit(name, make_png(w, h, ctype, depth, interlace, px, plte, trns),
                     depth if ctype == 0 else 8)

# A few PNGs written by Pillow itself.
base = Image.new("RGBA", (37, 23))
base.putdata([(rnd.randrange(256), rnd.randrange(256), rnd.randrange(256), rnd.randrange(256)) for _ in range(37 * 23)])
emit_saved("pil_rgba.png", base)
emit_saved("pil_rgb.png", base.convert("RGB"), optimize=True)
emit_saved("pil_l.png", base.convert("L"))
emit_saved("pil_1.png", base.convert("1"))
emit_saved("pil_p.png", base.convert("RGB").quantize(colors=13))
pt = base.convert("RGB").quantize(colors=7)
emit_saved("pil_p_trns.png", pt, transparency=3)
emit_saved("pil_p_bits2.png", pt, bits=2)

# ---------------------------------------------------------------- BMP
emit_saved("pil_1.bmp", base.convert("1"))
emit_saved("pil_l.bmp", base.convert("L"))
emit_saved("pil_p.bmp", base.convert("RGB").quantize(colors=200))
emit_saved("pil_rgb.bmp", base.convert("RGB"))
emit_saved("pil_rgba.bmp", base)


def bmp(w, h, bpp, rows, compression=0, palette=b"", masks=None, header=40, top_down=False, pal_entry=4):
    """Assemble a BMP; `rows` is the already-encoded pixel data."""
    if header == 12:
        info = struct.pack("<IHHHH", 12, w, h, 1, bpp)
    else:
        info = struct.pack("<IiiHHIIiiII", header, w, -h if top_down else h, 1, bpp, compression,
                           len(rows), 2835, 2835, len(palette) // pal_entry, 0)
        if header > 40:
            m = masks or (0, 0, 0, 0)
            ext = struct.pack("<IIII", *m)
            if header > 56:
                ext += b"BGRs" + bytes(36) + bytes(12)  # colour space, endpoints, gamma
            if header > 108:
                ext += struct.pack("<IIII", 4, 0, 0, 0)  # intent, profile, reserved
            info += ext[: header - 40]
        elif masks is not None:
            info += struct.pack("<III", *masks[:3])
    off = 14 + len(info) + len(palette)
    return b"BM" + struct.pack("<IHHI", off + len(rows), 0, 0, off) + info + palette + rows


def rows_of(w, h, bpp, fn, top_down=False):
    """Encode rows (bottom-up unless top_down) using fn(x, y) -> int pixel value."""
    stride = (w * bpp + 31) // 32 * 4
    out = bytearray()
    for r in range(h):
        y = r if top_down else h - 1 - r
        if bpp < 8:
            line = pack([fn(x, y) for x in range(w)], bpp)
        else:
            line = b"".join(fn(x, y).to_bytes(bpp // 8, "little") for x in range(w))
        out += line + bytes(stride - len(line))
    return bytes(out)


W, H = 19, 7
for bpp in (1, 4, 8):
    n = 1 << bpp
    pal = b"".join(bytes([rnd.randrange(256), rnd.randrange(256), rnd.randrange(256), 0]) for _ in range(n))
    vals = [[rnd.randrange(n) for _ in range(W)] for _ in range(H)]
    emit("bmp_pal%d.bmp" % bpp, bmp(W, H, bpp, rows_of(W, H, bpp, lambda x, y: vals[y][x]), palette=pal))
    emit("bmp_pal%d_td.bmp" % bpp,
         bmp(W, H, bpp, rows_of(W, H, bpp, lambda x, y: vals[y][x], True), palette=pal, top_down=True))
    pal3 = b"".join(pal[i:i + 3] for i in range(0, len(pal), 4))
    emit("bmp_core%d.bmp" % bpp, bmp(W, H, bpp, rows_of(W, H, bpp, lambda x, y: vals[y][x]), palette=pal3,
                                     header=12, pal_entry=3))

v16 = [[rnd.randrange(65536) for _ in range(W)] for _ in range(H)]
emit("bmp_555.bmp", bmp(W, H, 16, rows_of(W, H, 16, lambda x, y: v16[y][x] & 0x7FFF)))
emit("bmp_565.bmp", bmp(W, H, 16, rows_of(W, H, 16, lambda x, y: v16[y][x]), compression=3,
                        masks=(0xF800, 0x07E0, 0x001F)))
emit("bmp_565_v5.bmp", bmp(W, H, 16, rows_of(W, H, 16, lambda x, y: v16[y][x]), compression=3,
                           masks=(0xF800, 0x07E0, 0x001F, 0), header=124))
v24 = [[rnd.randrange(1 << 24) for _ in range(W)] for _ in range(H)]
emit("bmp_24.bmp", bmp(W, H, 24, rows_of(W, H, 24, lambda x, y: v24[y][x])))
emit("bmp_24_td.bmp", bmp(W, H, 24, rows_of(W, H, 24, lambda x, y: v24[y][x], True), top_down=True))
emit("bmp_core24.bmp", bmp(W, H, 24, rows_of(W, H, 24, lambda x, y: v24[y][x]), header=12))
v32 = [[rnd.randrange(1 << 32) for _ in range(W)] for _ in range(H)]
emit("bmp_32.bmp", bmp(W, H, 32, rows_of(W, H, 32, lambda x, y: v32[y][x])))
emit("bmp_32_bf.bmp", bmp(W, H, 32, rows_of(W, H, 32, lambda x, y: v32[y][x]), compression=3,
                          masks=(0xFF0000, 0xFF00, 0xFF)))
for hdr in (56, 108, 124):
    emit("bmp_32_alpha_v%d.bmp" % hdr,
         bmp(W, H, 32, rows_of(W, H, 32, lambda x, y: v32[y][x], True), compression=3,
             masks=(0xFF0000, 0xFF00, 0xFF, 0xFF000000), header=hdr, top_down=True))
emit("bmp_32_rgba_order.bmp", bmp(W, H, 32, rows_of(W, H, 32, lambda x, y: v32[y][x]), compression=3,
                                  masks=(0xFF, 0xFF00, 0xFF0000, 0xFF000000), header=124))


def rle8(lines):
    o = bytearray()
    for li, line in enumerate(lines):
        i = 0
        while i < len(line):
            j = i
            while j < len(line) and line[j] == line[i] and j - i < 255:
                j += 1
            if j - i >= 2 or len(line) - i < 3:
                o += bytes([j - i, line[i]])
                i = j
            else:
                n = min(rnd.randint(3, 20), len(line) - i)
                o += bytes([0, n]) + bytes(line[i:i + n]) + (b"\0" if n % 2 else b"")
                i += n
        o += b"\0\0" if li + 1 < len(lines) else b""
    return bytes(o + b"\0\1")


def rle4(lines):
    o = bytearray()
    for li, line in enumerate(lines):
        i = 0
        while i < len(line):
            if rnd.random() < 0.5 or len(line) - i < 3:
                # Run alternating two colours.
                n = min(rnd.randint(1, 9), len(line) - i)
                a, b = line[i], line[i + 1] if i + 1 < len(line) else 0
                o += bytes([n, a << 4 | b])
                for k in range(n):
                    line[i + k] = a if k % 2 == 0 else b
                i += n
            else:
                n = min(rnd.randint(3, 12), len(line) - i)
                lit = pack(line[i:i + n], 4)
                o += bytes([0, n]) + lit + (b"\0" if len(lit) % 2 else b"")
                i += n
        o += b"\0\0" if li + 1 < len(lines) else b""
    return bytes(o + b"\0\1")


pal = b"".join(bytes([rnd.randrange(256), rnd.randrange(256), rnd.randrange(256), 0]) for _ in range(256))
lines = [[rnd.choice([1, 1, 1, 5, rnd.randrange(256)]) for _ in range(W)] for _ in range(H)]
emit("bmp_rle8.bmp", bmp(W, H, 8, rle8(lines), compression=1, palette=pal))
lines = [[rnd.choice([2, 2, 7, rnd.randrange(16)]) for _ in range(W)] for _ in range(H)]
emit("bmp_rle4.bmp", bmp(W, H, 4, rle4(lines), compression=2, palette=pal[:64]))

with open(os.path.join(out, "manifest.txt"), "w") as f:
    f.write("\n".join(manifest) + "\n")
"#####;

#[test]
fn pil_generated_images_decode_identically() {
    if !have_pil() {
        return;
    }
    let dir = scratch_dir("gen");
    let script = dir.join("gen.py");
    fs::write(&script, GEN_SCRIPT).unwrap();
    let out = Command::new("python3")
        .arg("-I")
        .arg(&script)
        .arg(&dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "generator failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let manifest = fs::read_to_string(dir.join("manifest.txt")).unwrap();
    let mut checked = 0;
    let mut failures = Vec::new();
    for line in manifest.lines().filter(|l| !l.is_empty()) {
        let mut parts = line.split(' ');
        let name = parts.next().unwrap();
        let w: u32 = parts.next().unwrap().parse().unwrap();
        let h: u32 = parts.next().unwrap().parse().unwrap();
        let data = fs::read(dir.join(name)).unwrap();
        let expected = rgba_to_argb(&fs::read(dir.join(format!("{name}.rgba"))).unwrap());
        match decode(&data) {
            Ok(img) if (img.width, img.height) == (w, h) && img.pixels == expected => {}
            Ok(img) => {
                let first = img.pixels.iter().zip(&expected).position(|(a, b)| a != b);
                failures.push(format!(
                    "{name}: {}x{} vs {w}x{h}, first mismatch at {first:?}: {:08X?} vs {:08X?}",
                    img.width,
                    img.height,
                    first.map(|i| img.pixels[i]),
                    first.map(|i| expected[i]),
                ));
            }
            Err(e) => failures.push(format!("{name}: {e:?}")),
        }
        checked += 1;
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(
        failures.is_empty(),
        "{} of {checked} failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(checked > 100, "only {checked} images generated");
    std::eprintln!("{checked} Pillow-verified images decoded identically");
}

/// Has Pillow decode `path` and returns its RGBA pixels as `0xAARRGGBB`.
fn pil_decode(path: &Path) -> (u32, u32, Vec<u32>) {
    let rgba = path.with_extension("rgba");
    let code = "import sys; from PIL import Image\n\
                im = Image.open(sys.argv[1]); im.load()\n\
                open(sys.argv[2], 'wb').write(im.convert('RGBA').tobytes())\n\
                print(im.size[0], im.size[1], im.mode)";
    let out = Command::new("python3")
        .args(["-I", "-c", code])
        .arg(path)
        .arg(&rgba)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "Pillow failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    let mut it = text.split_whitespace();
    let w = it.next().unwrap().parse().unwrap();
    let h = it.next().unwrap().parse().unwrap();
    assert_eq!(it.next(), Some("RGB"));
    (w, h, rgba_to_argb(&fs::read(rgba).unwrap()))
}

#[test]
fn encoded_files_are_readable_by_pil() {
    if !have_pil() {
        return;
    }
    let dir = scratch_dir("enc");
    for &(w, h) in &[(1, 1), (31, 17), (200, 150)] {
        let px = if w > 100 {
            photo_like(w, h)
        } else {
            random_pixels((w * h) as usize, w)
        };
        for (ext, data) in [
            ("png", encode_png(w, h, &px)),
            ("bmp", encode_bmp(w, h, &px)),
        ] {
            let path = dir.join(format!("enc_{w}x{h}.{ext}"));
            fs::write(&path, data).unwrap();
            assert_eq!(pil_decode(&path), (w, h, opaque(&px)), "{}", path.display());
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn png16_roundtrip_via_decoder() {
    // 16-bit encode, decode keeps the high byte of every sample.
    let px: [u64; 4] = [0xffff_1234_5678_9abc, 0xffff_ffff_0000_8000, 0, 0xffff_0101_0202_0303];
    let png = crate::encode_png16(2, 2, &px);
    let img = crate::decode_png(&png).unwrap();
    assert_eq!(img.width, 2);
    assert_eq!(img.pixels[0], 0xff12_569a);
    assert_eq!(img.pixels[1], 0xffff_0080);
}

#[test]
fn png64_keeps_16_bits() {
    let px: Vec<u64> = (0..64u64).map(|i| 0xffff_0000_0000_0000 | (i * 1021) << 32 | (65535 - i * 999) << 16 | (i * 7 + 3)).collect();
    let png = crate::encode_png16(8, 8, &px);
    let (w, h, out) = crate::decode_png64(&png).unwrap();
    assert_eq!((w, h), (8, 8));
    assert_eq!(out, px);
}
