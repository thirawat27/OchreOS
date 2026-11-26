#!/usr/bin/env python3
"""Renders the boot splash image (assets/boot/splash.png, shipped as
/sys/boot/splash.png). The kernel shows it right after the bootloader and the
window server animates a spinner on top of it, so only the spinner is drawn
by code. Run from the repository root: python3 tools/boot/gen_splash.py

Layout contract with kernel/src/splash.rs: 1280x800 design, logo centred at
y = 0.40 H, wordmark at y = 0.54 H, the spinner is drawn at y = 0.70 H."""
import os
import random
import subprocess
import tempfile

from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
W, H = 1280, 800


def background():
    random.seed(7)
    img = Image.new("RGB", (W, H))
    px = img.load()
    # Deep blue-grey base, a little lighter at the centre, with a faint warm
    # glow behind the logo. Dithered (+-0.5 LSB) so 8 bits never band.
    gx, gy = W / 2, H * 0.40
    for y in range(H):
        for x in range(W):
            dx, dy = (x - W / 2) / W, (y - H / 2) / H
            vign = 1.0 - min(1.0, (dx * dx + dy * dy) * 1.6)
            r, g, b = 10 + 9 * vign, 12 + 10 * vign, 17 + 13 * vign
            d2 = ((x - gx) / 330) ** 2 + ((y - gy) / 260) ** 2
            glow = max(0.0, 1.0 - d2) ** 2
            r += 48 * glow
            g += 24 * glow
            b += 6 * glow
            n = random.random() - 0.5
            px[x, y] = (int(r + n + 0.5), int(g + n + 0.5), int(b + n + 0.5))
    return img


def logo_image(size):
    svg = os.path.join(ROOT, "art", "icons", "logo.svg")
    with tempfile.TemporaryDirectory() as td:
        out = os.path.join(td, "logo.png")
        subprocess.run(["rsvg-convert", "-w", str(size * 4), "-h", str(size * 4), "-o", out, svg], check=True)
        return Image.open(out).convert("RGBA").resize((size, size), Image.LANCZOS)


def paste_logo(img, size, cy):
    logo = logo_image(size)
    # soft shadow under the logo
    sh = Image.new("RGBA", (size + 80, size + 80), (0, 0, 0, 0))
    sh.paste((0, 0, 0, 150), (40, 52, 40 + size, 52 + size), logo.split()[3])
    sh = sh.filter(ImageFilter.GaussianBlur(14))
    lx, ly = W // 2 - size // 2, cy - size // 2
    img.paste(sh, (lx - 40, ly - 40), sh)
    img.paste(logo, (lx, ly), logo)


def main():
    img = background()
    paste_logo(img, 168, int(H * 0.40))
    # Wordmark
    font = ImageFont.truetype(os.path.join(ROOT, "assets", "fonts", "NotoSans-Bold.ttf"), 44)
    d = ImageDraw.Draw(img)
    text = "Ochre"
    # letter-spaced wordmark
    spacing = 3
    widths = [d.textlength(ch, font=font) for ch in text]
    total = sum(widths) + spacing * (len(text) - 1)
    x = W / 2 - total / 2
    ty = int(H * 0.54) - 30
    for ch, cw in zip(text, widths):
        d.text((x, ty), ch, font=font, fill=(244, 239, 232))
        x += cw + spacing
    out = os.path.join(ROOT, "assets", "boot", "splash.png")
    img.save(out, optimize=True)
    print("wrote", out, os.path.getsize(out) // 1024, "KB")
    # Bootloader menu background: the same backdrop, a smaller logo high up and
    # no wordmark, so the centred menu text stays readable.
    menu = background()
    paste_logo(menu, 96, int(H * 0.17))
    out = os.path.join(ROOT, "assets", "boot", "menu.png")
    menu.save(out, optimize=True)
    print("wrote", out, os.path.getsize(out) // 1024, "KB")


if __name__ == "__main__":
    main()
