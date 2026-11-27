#!/usr/bin/env python3
"""Chess piece images for apps/chess (international and Thai sets).

Writes SVG sources to art/chess/ and 64-pixel PNGs to apps/chess/pieces/
(<w|b><letter>.png; letters p n b r q k for international chess, and for
makruk: c (bia, a flat shell), s (khon), m (met), t (khun); ma and ruea use
the knight and rook). Run from the repository root:
python3 tools/chess/pieces.py
"""
import os
import subprocess

from PIL import Image

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
SRC = os.environ.get("PIECES_SRC") or os.path.join(ROOT, "art", "chess")
OUT = os.environ.get("PIECES_OUT") or os.path.join(ROOT, "apps", "chess", "pieces")
SIZE = 64

BASE = '<path d="M24 89 H76 Q81 89 81 84 V83 Q81 78 76 78 H24 Q19 78 19 83 V84 Q19 89 24 89 Z"/>'
# A collar under the head of most pieces.
def collar(y, half):
    return f'<path d="M{50 - half} {y} H{50 + half} Q{52 + half} {y + 3} {50 + half} {y + 6} H{50 - half} Q{48 - half} {y + 3} {50 - half} {y} Z"/>'

SHAPES = {
    # International chess (Staunton-like silhouettes).
    "p": BASE + '<path d="M33 78 Q35 62 44 55 H56 Q65 62 67 78 Z"/>' + collar(49, 10)
    + '<circle cx="50" cy="36" r="12"/>',
    "r": BASE + '<path d="M31 78 L35 50 H65 L69 78 Z"/>' + collar(44, 17)
    + '<path d="M31 44 V22 H40 V29 H46 V22 H54 V29 H60 V22 H69 V44 Z"/>',
    "n": BASE + '<path d="M31 78 Q29 62 41 53 Q36 50 30 54 Q21 57 21 48 Q22 40 33 30 Q37 22 44 17 L46 9 L53 16 Q76 22 76 50 Q76 66 70 78 Z"/>'
    '<circle cx="40" cy="30" r="3" class="eye"/><path d="M54 22 Q68 34 66 56" class="cut" stroke-width="2.5"/>',
    "b": BASE + '<path d="M35 78 Q38 66 43 62 H57 Q62 66 65 78 Z"/>' + collar(57, 11)
    + '<path d="M50 17 C33 30 34 47 42 57 H58 C66 47 67 30 50 17 Z"/><circle cx="50" cy="13" r="5"/>'
    '<path d="M51 30 L58 42" class="cut" stroke-width="4"/>',
    "q": BASE + '<path d="M32 78 Q36 63 41 58 H59 Q64 63 68 78 Z"/>' + collar(53, 14)
    + '<path d="M36 53 L25 27 L39 41 L43 21 L50 39 L57 21 L61 41 L75 27 L64 53 Z"/>'
    + "".join(f'<circle cx="{x}" cy="{y}" r="4.5"/>' for x, y in [(25, 24), (43, 17), (50, 13), (57, 17), (75, 24)]),
    "k": BASE + '<path d="M32 78 Q36 63 41 58 H59 Q64 63 68 78 Z"/>' + collar(53, 14)
    + '<path d="M37 53 Q24 42 32 34 Q40 27 50 37 Q60 27 68 34 Q76 42 63 53 Z"/>'
    '<path d="M47 33 V24 H41 V18 H47 V11 H53 V18 H59 V24 H53 V33 Z"/>',
    # Thai chess.
    "c": BASE + '<path d="M26 78 Q24 52 50 47 Q76 52 74 78 Z"/>'
    '<path d="M40 62 Q50 56 60 62" class="cut" stroke-width="3"/>',
    "s": BASE + '<path d="M31 78 Q33 62 41 57 Q31 47 41 37 Q47 31 50 18 Q53 31 59 37 Q69 47 59 57 Q67 62 69 78 Z"/>'
    '<path d="M39 57 H61" class="cut" stroke-width="3"/>',
    "m": BASE + '<path d="M31 78 Q31 52 50 44 Q69 52 69 78 Z"/><circle cx="50" cy="37" r="9"/>',
    "t": BASE + '<path d="M29 78 Q31 64 39 60 V52 H61 V60 Q69 64 71 78 Z"/>'
    '<path d="M39 52 L43 40 H57 L61 52 Z"/><path d="M43 40 L47 28 H53 L57 40 Z"/><path d="M47 28 L50 9 L53 28 Z"/>',
}

STYLE = {
    "w": ('#fbf6ea', '#2a2520'),
    "b": ('#2d2925', '#f3e9d2'),
}


def svg(letter, side):
    fill, stroke = STYLE[side]
    body = SHAPES[letter]
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">'
        '<defs><filter id="s"><feDropShadow dx="0" dy="2" stdDeviation="2" flood-opacity=".35"/></filter></defs>'
        f'<style>path,circle,ellipse{{fill:{fill};stroke:{stroke};stroke-width:3;stroke-linejoin:round}}'
        f'.cut{{fill:none;stroke:{stroke}}}.eye{{fill:{stroke};stroke:{stroke}}}</style>'
        f'<g filter="url(#s)">{body}</g></svg>'
    )


def main():
    os.makedirs(SRC, exist_ok=True)
    os.makedirs(OUT, exist_ok=True)
    for side in "wb":
        for letter in SHAPES:
            sp = os.path.join(SRC, f"{side}{letter}.svg")
            with open(sp, "w") as f:
                f.write(svg(letter, side))
            op = os.path.join(OUT, f"{side}{letter}.png")
            subprocess.run(["rsvg-convert", "-w", str(SIZE * 4), "-h", str(SIZE * 4), "-o", op, sp], check=True)
            Image.open(op).convert("RGBA").resize((SIZE, SIZE), Image.LANCZOS).save(op, optimize=True)
    print("pieces:", len(SHAPES) * 2)


if __name__ == "__main__":
    main()
