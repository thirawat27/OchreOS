#!/usr/bin/env python3
"""Ochre icon set generator.

Writes the SVG sources of every icon to art/icons/ and renders them with
rsvg-convert into assets/icons/<name>-<size>.png (shipped in /sys/icons).
Run from the repository root:  python3 tools/icons/gen.py

Design language: superellipse ("squircle") tiles with rich two-stop
gradients and a soft drop shadow, a faint inner rim light, and glyphs with
their own subtle shadow. File-type icons have no tile; toolbar glyphs are
white masks tinted at draw time.
"""
import math
import os
import subprocess
import sys

from PIL import Image

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
SRC = os.path.join(ROOT, "art", "icons")
OUT = os.path.join(ROOT, "assets", "icons")
APP_SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128]
GLYPH_SIZES = [16, 18, 20, 24, 32, 48]


def squircle(cx=128, cy=128, r=112, n=5.0, steps=160):
    pts = []
    for i in range(steps):
        t = 2 * math.pi * i / steps
        c, s = math.cos(t), math.sin(t)
        x = cx + r * math.copysign(abs(c) ** (2 / n), c)
        y = cy + r * math.copysign(abs(s) ** (2 / n), s)
        pts.append(f"{x:.2f},{y:.2f}")
    return "M" + " L".join(pts) + " Z"


SQ = squircle()


def gear(cx, cy, teeth, r_out, r_in, hole):
    pts = []
    n = teeth * 4
    for i in range(n):
        a = 2 * math.pi * i / n - math.pi / 2
        phase = i % 4
        r = r_out if phase in (1, 2) else r_in
        # widen tooth tips a little for a modern, chunky gear
        da = (math.pi / n) * (0.35 if phase == 1 else -0.35 if phase == 2 else 0)
        pts.append(f"{cx + r * math.cos(a + da):.2f},{cy + r * math.sin(a + da):.2f}")
    outer = "M" + " L".join(pts) + " Z"
    inner = f"M{cx + hole},{cy} A{hole},{hole} 0 1,0 {cx - hole},{cy} A{hole},{hole} 0 1,0 {cx + hole},{cy} Z"
    return outer + " " + inner


def svg(body, defs=""):
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256"><defs>{defs}</defs>{body}</svg>'


def lin(id_, c0, c1, x1=0, y1=0, x2=0.35, y2=1):
    return f'<linearGradient id="{id_}" x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}"><stop offset="0" stop-color="{c0}"/><stop offset="1" stop-color="{c1}"/></linearGradient>'


def lin3(id_, c0, c1, c2, x1=0, y1=0, x2=1, y2=1):
    return (f'<linearGradient id="{id_}" x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}"><stop offset="0" stop-color="{c0}"/>'
            f'<stop offset=".55" stop-color="{c1}"/><stop offset="1" stop-color="{c2}"/></linearGradient>')


def rad(id_, c0, c1, cx=0.3, cy=0.25, r=0.9, o0=1, o1=1):
    return (f'<radialGradient id="{id_}" cx="{cx}" cy="{cy}" r="{r}"><stop offset="0" stop-color="{c0}" stop-opacity="{o0}"/>'
            f'<stop offset="1" stop-color="{c1}" stop-opacity="{o1}"/></radialGradient>')


SHADOWS = (
    '<filter id="ds" x="-25%" y="-25%" width="150%" height="150%"><feDropShadow dx="0" dy="7" stdDeviation="7" flood-color="#0b0f19" flood-opacity=".30"/></filter>'
    '<filter id="gs" x="-30%" y="-30%" width="160%" height="160%"><feDropShadow dx="0" dy="4" stdDeviation="5" flood-color="#0b0f19" flood-opacity=".24"/></filter>'
    '<filter id="glow" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="7"/></filter>'
)


def app(c0, c1, glyph, extra_defs="", angle=(0, 0, 0.35, 1)):
    """A tile icon: gradient squircle + rim light + glyph."""
    defs = SHADOWS + lin("bg", c0, c1, *angle) + rad("sheen", "#ffffff", "#ffffff", .28, .12, .85, .22, 0) \
        + ('<linearGradient id="rim" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".55"/>'
           '<stop offset=".45" stop-color="#fff" stop-opacity="0"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></linearGradient>') \
        + f'<clipPath id="tile"><path d="{SQ}"/></clipPath>' + extra_defs
    body = (f'<path d="{SQ}" fill="url(#bg)" filter="url(#ds)"/>'
            f'<path d="{SQ}" fill="url(#sheen)"/>'
            f'<path d="{SQ}" fill="none" stroke="url(#rim)" stroke-width="3" stroke-opacity=".6" clip-path="url(#tile)"/>'
            f'<g filter="url(#gs)">{glyph}</g>')
    return svg(body, defs)


def bare(glyph, extra_defs=""):
    """An object icon without a tile (file types, devices)."""
    return svg(f'<g filter="url(#ds)">{glyph}</g>', SHADOWS + extra_defs)


def mono(body):
    """A white glyph on a 24-unit grid, scaled into the 256 canvas."""
    return svg(f'<g transform="scale(10.6667)" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{body}</g>')


ICONS = {}

# ---- applications --------------------------------------------------------------------

FOLDER = ('<path d="M44 82 Q44 66 60 66 H104 Q114 66 120 74 L128 84 H196 Q212 84 212 100 V176 Q212 192 196 192 H60 Q44 192 44 176 Z" fill="url(#fback)"/>'
          '<path d="M44 106 Q44 96 56 96 H200 Q212 96 212 108 V178 Q212 194 196 194 H60 Q44 194 44 178 Z" fill="url(#ffront)"/>'
          '<path d="M56 100 H200" stroke="#fff6d6" stroke-opacity=".9" stroke-width="3" stroke-linecap="round"/>')
FOLDER_DEFS = lin("fback", "#ffcb52", "#f29c1f") + lin("ffront", "#ffe39a", "#ffbd3a", 0, 0, 0, 1)

ICONS["files"] = app("#5aa8ff", "#1f5fe0", FOLDER, FOLDER_DEFS)

ICONS["terminal"] = app("#454b59", "#14161b", (
    '<rect x="58" y="70" width="140" height="116" rx="14" fill="#0b0d11" fill-opacity=".35"/>'
    '<path d="M84 104 L112 128 L84 152" fill="none" stroke="#ffffff" stroke-width="15" stroke-linecap="round" stroke-linejoin="round"/>'
    '<rect x="124" y="146" width="52" height="13" rx="6.5" fill="#6ef0b5" filter="url(#glow)" opacity=".8"/>'
    '<rect x="124" y="146" width="52" height="13" rx="6.5" fill="#7dffc4"/>'))

ICONS["notepad"] = app("#ffd75e", "#f39a1b", (
    '<rect x="66" y="52" width="124" height="152" rx="14" fill="url(#paper)"/>'
    + "".join(f'<rect x="86" y="{y}" width="{w}" height="8" rx="4" fill="#a7b0be"/>' for y, w in [(96, 84), (118, 84), (140, 84), (162, 52)])
    + "".join(f'<circle cx="{x}" cy="56" r="7" fill="#3a3f4a"/><rect x="{x-3}" y="40" width="6" height="20" rx="3" fill="#5b6270"/>' for x in (94, 128, 162))
    + '<g transform="rotate(40 170 170)"><rect x="160" y="112" width="22" height="78" rx="4" fill="#ff7a45"/><rect x="160" y="104" width="22" height="14" rx="4" fill="#ff9fb5"/>'
      '<path d="M160 190 L182 190 L171 212 Z" fill="#ffe0b8"/><path d="M167 204 L175 204 L171 212 Z" fill="#2b2f36"/></g>'),
    lin("paper", "#ffffff", "#eef1f6", 0, 0, 0, 1))

ICONS["browser"] = app("#38c6ff", "#5a3df0", (
    '<circle cx="128" cy="128" r="70" fill="url(#globe)"/>'
    '<g fill="none" stroke="#ffffff" stroke-width="7" stroke-opacity=".92">'
    '<circle cx="128" cy="128" r="70"/><ellipse cx="128" cy="128" rx="30" ry="70"/>'
    '<path d="M58 128 H198"/><path d="M68 94 Q128 106 188 94"/><path d="M68 162 Q128 150 188 162"/></g>'
    '<ellipse cx="128" cy="128" rx="100" ry="34" fill="none" stroke="#ffd166" stroke-width="8" transform="rotate(-24 128 128)" stroke-dasharray="250 40"/>'),
    rad("globe", "#ffffff", "#ffffff", .35, .3, .8, .35, .08), angle=(0, 0, 1, 1))

keys = []
for r in range(4):
    for c in range(4):
        x = 62 + c * 34
        y = 104 + r * 26
        if c == 3:
            col = "#ff9f0a"
        elif r == 0:
            col = "#c9ced8"
        else:
            col = "#6b717d"
        keys.append(f'<rect x="{x}" y="{y}" width="28" height="20" rx="7" fill="{col}"/>')
ICONS["calc"] = app("#4b505b", "#1d2026", (
    '<rect x="60" y="52" width="136" height="40" rx="10" fill="#9ff0c4"/>'
    '<rect x="146" y="64" width="38" height="16" rx="4" fill="#1d4d36" fill-opacity=".7"/>' + "".join(keys)))

ICONS["settings"] = app("#aab4c4", "#4f596b", (
    f'<path d="{gear(128, 128, 10, 84, 66, 30)}" fill="url(#metal)" fill-rule="evenodd"/>'
    '<circle cx="128" cy="128" r="46" fill="none" stroke="#9aa4b4" stroke-width="5" stroke-opacity=".6"/>'),
    lin("metal", "#ffffff", "#d3d9e3", 0, 0, 0, 1))

ICONS["paint"] = app("#ff8fb1", "#8b4dff", (
    '<path d="M128 52 C178 52 214 86 214 124 C214 150 196 158 178 152 C160 146 150 160 158 176 C168 196 150 208 124 206 C80 202 44 170 44 128 C44 86 82 52 128 52 Z" fill="url(#pal)"/>'
    '<circle cx="92" cy="104" r="15" fill="#ff5c6c"/><circle cx="130" cy="86" r="15" fill="#ffc53d"/>'
    '<circle cx="170" cy="104" r="15" fill="#3ecf8e"/><circle cx="82" cy="146" r="15" fill="#4c8dff"/>'
    '<circle cx="118" cy="172" r="13" fill="#b45cff"/>'),
    lin("pal", "#ffffff", "#f1ecf7", 0, 0, 0, 1), angle=(0, 0, 1, 1))

ICONS["taskmgr"] = app("#2ad6b0", "#0b7c99", (
    '<rect x="52" y="60" width="152" height="136" rx="18" fill="#ffffff" fill-opacity=".16"/>'
    '<path d="M64 168 L96 136 L124 150 L156 102 L192 118 L192 184 L64 184 Z" fill="#ffffff" fill-opacity=".28"/>'
    '<path d="M64 168 L96 136 L124 150 L156 102 L192 118" fill="none" stroke="#ffffff" stroke-width="10" stroke-linecap="round" stroke-linejoin="round"/>'
    '<circle cx="156" cy="102" r="10" fill="#ffffff"/>'))

# Clock: a white face with hands.
ICONS["clock"] = app("#ffb35c", "#e0561f", (
    '<circle cx="128" cy="128" r="80" fill="url(#face)"/>'
    + "".join(f'<rect x="125" y="56" width="6" height="16" rx="3" fill="#5b6270" transform="rotate({a} 128 128)"/>' for a in range(0, 360, 30))
    + '<path d="M128 128 L128 80" stroke="#2b2f36" stroke-width="10" stroke-linecap="round"/>'
    '<path d="M128 128 L164 146" stroke="#2b2f36" stroke-width="8" stroke-linecap="round"/>'
    '<path d="M128 128 L96 176" stroke="#ff5a36" stroke-width="4" stroke-linecap="round"/>'
    '<circle cx="128" cy="128" r="9" fill="#ff5a36"/>'),
    lin("face", "#ffffff", "#eef1f6", 0, 0, 0, 1))

# Calendar: a page with a red band and a date.
ICONS["calendar"] = app("#ff8b8b", "#d7263d", (
    '<rect x="58" y="62" width="140" height="140" rx="18" fill="#ffffff"/>'
    '<path d="M58 80 Q58 62 76 62 H180 Q198 62 198 80 V100 H58 Z" fill="#ff4b55"/>'
    + "".join(f'<rect x="{x}" y="50" width="10" height="28" rx="5" fill="#5b6270"/>' for x in (88, 158))
    + "".join(f'<rect x="{78 + c * 26}" y="{116 + r * 24}" width="18" height="14" rx="4" fill="{"#ff4b55" if (r, c) == (1, 2) else "#c9ced8"}"/>' for r in range(3) for c in range(4))))

# Archives: a box with a zipper.
ICONS["archives"] = app("#c99b6d", "#7a4b2a", (
    '<path d="M60 92 L128 64 L196 92 L196 176 L128 204 L60 176 Z" fill="url(#box)"/>'
    '<path d="M60 92 L128 120 L196 92" fill="none" stroke="#8a5a34" stroke-width="5"/>'
    '<path d="M128 120 V204" stroke="#8a5a34" stroke-width="5"/>'
    + "".join(f'<rect x="{122 if i % 2 else 128}" y="{126 + i * 10}" width="6" height="6" fill="#5b3a22"/>' for i in range(7))),
    lin("box", "#f3d6a8", "#d6a96e", 0, 0, 0, 1))

# Disks: a drive with a light.
ICONS["disks"] = app("#8fa3bf", "#3c4b63", (
    '<rect x="52" y="92" width="152" height="76" rx="16" fill="url(#drive)"/>'
    '<rect x="68" y="146" width="80" height="8" rx="4" fill="#9aa4b4"/>'
    '<circle cx="180" cy="150" r="7" fill="#4ade80"/>'),
    lin("drive", "#ffffff", "#c9d1dd", 0, 0, 0, 1))

# System Log: lines of text in a document with a magnifier.
ICONS["logs"] = app("#7c8db5", "#2e3a5c", (
    '<rect x="62" y="52" width="116" height="152" rx="14" fill="#ffffff"/>'
    + "".join(f'<rect x="78" y="{y}" width="{w}" height="8" rx="4" fill="{c}"/>' for y, w, c in [(76, 70, "#a7b0be"), (96, 84, "#a7b0be"), (116, 60, "#ff6b6b"), (136, 76, "#a7b0be"), (156, 50, "#a7b0be")])
    + '<circle cx="168" cy="166" r="26" fill="none" stroke="#2b2f36" stroke-width="10"/>'
    '<path d="M186 184 L210 208" stroke="#2b2f36" stroke-width="12" stroke-linecap="round"/>'))

# Characters: letters of several scripts.
ICONS["charmap"] = app("#6dd3c7", "#18807a", (
    '<rect x="56" y="56" width="144" height="144" rx="20" fill="#ffffff" fill-opacity=".95"/>'
    '<text x="92" y="122" font-family="DejaVu Sans, sans-serif" font-size="56" font-weight="bold" fill="#18807a" text-anchor="middle">A</text>'
    '<text x="164" y="122" font-family="DejaVu Sans, sans-serif" font-size="56" font-weight="bold" fill="#e0561f" text-anchor="middle">Ж</text>'
    '<text x="92" y="186" font-family="DejaVu Sans, sans-serif" font-size="52" font-weight="bold" fill="#5a3df0" text-anchor="middle">Ω</text>'
    '<text x="164" y="186" font-family="DejaVu Sans, sans-serif" font-size="52" font-weight="bold" fill="#d7263d" text-anchor="middle">ก</text>'))

# Manual (help): a book with a question mark.
ICONS["manual"] = app("#7aa7ff", "#3a4fd6", (
    '<path d="M64 70 Q96 58 128 72 Q160 58 192 70 V194 Q160 182 128 196 Q96 182 64 194 Z" fill="url(#pages)"/>'
    '<path d="M128 72 V196" stroke="#c9ced8" stroke-width="4"/>'
    '<text x="128" y="160" font-family="DejaVu Sans, sans-serif" font-size="84" font-weight="bold" fill="#3a4fd6" text-anchor="middle">?</text>'),
    lin("pages", "#ffffff", "#e6eaf1", 0, 0, 0, 1))

# App Store: a shopping bag with a download arrow.
ICONS["store"] = app("#5ab8ff", "#1f5fd6", (
    '<path d="M98 92 Q98 56 128 56 Q158 56 158 92" fill="none" stroke="#ffffff" stroke-width="12" stroke-linecap="round"/>'
    '<path d="M62 88 H194 L184 200 Q183 210 172 210 H84 Q73 210 72 200 Z" fill="url(#bag)"/>'
    '<path d="M128 112 V172 M104 150 L128 174 L152 150" fill="none" stroke="#1f5fd6" stroke-width="14" stroke-linecap="round" stroke-linejoin="round"/>'),
    lin("bag", "#ffffff", "#e2ebf8", 0, 0, 0, 1))

# Unit Converter: a ruler and two arrows.
ICONS["units"] = app("#ffd35c", "#e08a1f", (
    '<rect x="52" y="76" width="152" height="52" rx="10" fill="#ffffff"/>'
    + "".join(f'<rect x="{66 + i * 16}" y="76" width="5" height="{26 if i % 2 == 0 else 16}" rx="2" fill="#7a5a1a"/>' for i in range(9))
    + '<path d="M70 168 H186 M166 150 L188 168 L166 186 M90 150 L68 168 L90 186" fill="none" stroke="#ffffff" stroke-width="12" stroke-linecap="round" stroke-linejoin="round"/>'))

# Sudoku: a 3x3 grid with a few digits.
ICONS["sudoku"] = app("#9b8cff", "#4b32c8", (
    '<rect x="56" y="56" width="144" height="144" rx="16" fill="#ffffff"/>'
    '<path d="M104 56 V200 M152 56 V200 M56 104 H200 M56 152 H200" stroke="#4b32c8" stroke-width="5"/>'
    '<text x="80" y="94" font-family="DejaVu Sans, sans-serif" font-size="34" font-weight="bold" fill="#2b2f36" text-anchor="middle">5</text>'
    '<text x="176" y="142" font-family="DejaVu Sans, sans-serif" font-size="34" font-weight="bold" fill="#2b2f36" text-anchor="middle">3</text>'
    '<text x="128" y="190" font-family="DejaVu Sans, sans-serif" font-size="34" font-weight="bold" fill="#e0561f" text-anchor="middle">9</text>'))

# Chess: a knight on a two-tone board.
ICONS["chess"] = app("#d9a066", "#8a5a2b", (
    "".join(f'<rect x="{56 + c * 36}" y="{56 + r * 36}" width="36" height="36" fill="{"#f3e2c4" if (r + c) % 2 == 0 else "#b07a46"}"/>' for r in range(4) for c in range(4))
    + '<path d="M96 196 Q94 168 116 150 Q108 144 96 150 Q82 152 84 140 Q88 124 110 112 L114 98 L124 108 Q160 112 164 156 Q166 180 160 196 Z" fill="#2d2925" stroke="#fbf6ea" stroke-width="5" stroke-linejoin="round"/>'
    '<circle cx="112" cy="128" r="5" fill="#fbf6ea"/>'))

TXT = 'font-family="DejaVu Sans, sans-serif" font-weight="bold" text-anchor="middle"'

# 2048: four tiles, one of them 2048.
ICONS["merge"] = app("#f6c26b", "#e0761f", (
    '<rect x="54" y="54" width="148" height="148" rx="18" fill="#bbada0"/>'
    '<rect x="64" y="64" width="62" height="62" rx="10" fill="#eee4da"/><rect x="130" y="64" width="62" height="62" rx="10" fill="#f2b179"/>'
    '<rect x="64" y="130" width="62" height="62" rx="10" fill="#f59563"/><rect x="130" y="130" width="62" height="62" rx="10" fill="#edc22e"/>'
    f'<text x="95" y="108" {TXT} font-size="30" fill="#776e65">2</text><text x="161" y="108" {TXT} font-size="30" fill="#fff">8</text>'
    f'<text x="95" y="174" {TXT} font-size="24" fill="#fff">16</text><text x="161" y="171" {TXT} font-size="17" fill="#fff">2048</text>'))

# Falling Blocks: an L, a T and a falling I.
_blk = lambda x, y, c: f'<rect x="{x}" y="{y}" width="30" height="30" rx="6" fill="{c}"/>'
ICONS["blocks"] = app("#3c4b7a", "#151a33", (
    "".join(_blk(x, y, "#5ee0a8") for x, y in [(64, 166), (96, 166), (128, 166), (128, 134)])
    + "".join(_blk(x, y, "#b18cff") for x, y in [(160, 166), (160, 134), (160, 102), (128, 102)])
    + "".join(_blk(x, y, "#38c6ff") for x, y in [(80, 54), (80, 86), (80, 118)])))

# Reversi: a board with black and white discs.
ICONS["reversi"] = app("#3fbf7f", "#16683f", (
    '<rect x="60" y="60" width="136" height="136" rx="14" fill="#1f5f3a"/>'
    '<path d="M94 60 V196 M128 60 V196 M162 60 V196 M60 94 H196 M60 128 H196 M60 162 H196" stroke="#2e8b57" stroke-width="3"/>'
    '<circle cx="111" cy="111" r="14" fill="#f4f4f0"/><circle cx="145" cy="145" r="14" fill="#f4f4f0"/>'
    '<circle cx="145" cy="111" r="14" fill="#1b1c21"/><circle cx="111" cy="145" r="14" fill="#1b1c21"/><circle cx="179" cy="111" r="14" fill="#1b1c21"/>'))

# Memory: two cards face up with the same shape, one face down.
ICONS["memory"] = app("#ff9ab8", "#c8326b", (
    '<rect x="44" y="70" width="64" height="88" rx="10" fill="#ffffff" transform="rotate(-10 76 114)"/>'
    '<circle cx="76" cy="114" r="18" fill="#d7263d" transform="rotate(-10 76 114)"/>'
    '<rect x="96" y="96" width="64" height="88" rx="10" fill="#4b6bff"/><rect x="104" y="104" width="48" height="72" rx="6" fill="none" stroke="#ffffff" stroke-opacity=".6" stroke-width="3"/>'
    '<rect x="148" y="70" width="64" height="88" rx="10" fill="#ffffff" transform="rotate(10 180 114)"/>'
    '<circle cx="180" cy="114" r="18" fill="#d7263d" transform="rotate(10 180 114)"/>'))

# To-do: a list with ticks.
ICONS["todo"] = app("#5ab8ff", "#2b5fd6", (
    '<rect x="62" y="52" width="132" height="152" rx="16" fill="#ffffff"/>'
    + "".join(f'<rect x="78" y="{y}" width="22" height="22" rx="6" fill="{f}" stroke="#2b5fd6" stroke-width="3"/>'
              f'<rect x="112" y="{y + 7}" width="{w}" height="8" rx="4" fill="#a7b0be"/>' for y, w, f in [(76, 64, "#2b5fd6"), (114, 54, "#2b5fd6"), (152, 60, "#ffffff")])
    + '<path d="M83 87 L88 92 L96 81 M83 125 L88 130 L96 119" fill="none" stroke="#ffffff" stroke-width="4" stroke-linecap="round" stroke-linejoin="round"/>'))

# Focus Timer: a tomato-red ring with a hand.
ICONS["focus"] = app("#ff8a5c", "#d23b1e", (
    '<circle cx="128" cy="136" r="66" fill="#ffffff"/>'
    '<path d="M128 70 A66 66 0 1 1 69 106" fill="none" stroke="#e0561f" stroke-width="14" stroke-linecap="round"/>'
    '<path d="M128 136 V98" stroke="#2b2f36" stroke-width="9" stroke-linecap="round"/><circle cx="128" cy="136" r="8" fill="#2b2f36"/>'
    '<path d="M112 58 Q128 44 144 58" fill="none" stroke="#3fbf7f" stroke-width="10" stroke-linecap="round"/>'))

# Password Maker: a key and asterisks.
ICONS["passgen"] = app("#7c8db5", "#2e3a5c", (
    '<circle cx="96" cy="112" r="34" fill="none" stroke="#ffd35c" stroke-width="16"/>'
    '<path d="M126 124 L190 168 M168 152 L156 170 M184 164 L174 180" stroke="#ffd35c" stroke-width="16" stroke-linecap="round"/>'
    f'<text x="128" y="214" {TXT} font-size="40" fill="#ffffff">* * *</text>'))

# Colour Picker: a colour wheel and a dropper.
_wheel = "".join(f'<path d="M128 128 L{128 + 76 * math.cos(math.radians(a)):.1f} {128 + 76 * math.sin(math.radians(a)):.1f} A76 76 0 0 1 {128 + 76 * math.cos(math.radians(a + 60)):.1f} {128 + 76 * math.sin(math.radians(a + 60)):.1f} Z" fill="{c}"/>'
                 for a, c in zip(range(-90, 270, 60), ["#ff5a5a", "#ffb547", "#ffe35c", "#5ee0a8", "#38a8ff", "#b18cff"]))
ICONS["colors"] = app("#ffffff", "#dfe5ef", (_wheel + '<circle cx="128" cy="128" r="30" fill="#ffffff"/>'
                                            '<circle cx="128" cy="128" r="18" fill="#38a8ff"/>'))

# Hex Viewer: rows of hex digits.
ICONS["hexview"] = app("#4b505b", "#1d2026", (
    '<rect x="52" y="62" width="152" height="132" rx="14" fill="#0b0d11" fill-opacity=".45"/>'
    + "".join(f'<text x="128" y="{y}" {TXT} font-size="24" fill="{c}">{s}</text>' for y, s, c in [(98, "7F 45 4C", "#7dffc4"), (134, "0A FF 2B", "#ffffff"), (170, "E1 03 9C", "#ffffff")])))

# Markdown Reader: a page with an M and a down arrow.
ICONS["mdview"] = app("#9aa6b8", "#4a5568", (
    '<rect x="56" y="70" width="144" height="116" rx="16" fill="#ffffff"/>'
    '<path d="M80 160 V96 L102 122 L124 96 V160" fill="none" stroke="#2b2f36" stroke-width="13" stroke-linecap="round" stroke-linejoin="round"/>'
    '<path d="M160 98 V156 M144 140 L160 158 L176 140" fill="none" stroke="#2b2f36" stroke-width="13" stroke-linecap="round" stroke-linejoin="round"/>'))

# Maths Practice: plus, minus, times, divide.
ICONS["mathquiz"] = app("#5ee0a8", "#18807a", (
    '<rect x="60" y="60" width="62" height="62" rx="14" fill="#ffffff"/><rect x="134" y="60" width="62" height="62" rx="14" fill="#ffffff"/>'
    '<rect x="60" y="134" width="62" height="62" rx="14" fill="#ffffff"/><rect x="134" y="134" width="62" height="62" rx="14" fill="#ffd35c"/>'
    '<path d="M91 76 V106 M76 91 H106 M150 91 H180 M80 150 L102 172 M102 150 L80 172 M150 165 H180" stroke="#18807a" stroke-width="9" stroke-linecap="round"/>'
    '<circle cx="165" cy="151" r="5" fill="#18807a"/><circle cx="165" cy="179" r="5" fill="#18807a"/>'))

# Typing Practice: a keyboard.
ICONS["typing"] = app("#b18cff", "#5f3dd6", (
    '<rect x="44" y="82" width="168" height="98" rx="16" fill="#ffffff"/>'
    + "".join(f'<rect x="{60 + c * 23}" y="{96 + r * 26}" width="19" height="20" rx="5" fill="#c9c2e8"/>' for r in range(2) for c in range(6) if 60 + c * 23 + 19 <= 198)
    + '<rect x="86" y="148" width="84" height="20" rx="5" fill="#5f3dd6"/>'))

# Repair & Recovery: a shield with a wrench.
ICONS["recovery"] = app("#5ee0a8", "#14806a", (
    '<path d="M128 44 L196 70 V124 C196 168 166 198 128 214 C90 198 60 168 60 124 V70 Z" fill="url(#shield)"/>'
    '<path d="M128 58 L182 79 V124 C182 159 159 184 128 198 Z" fill="#ffffff" fill-opacity=".35"/>'
    '<g transform="rotate(-45 128 128)">'
    '<rect x="119" y="112" width="18" height="70" rx="9" fill="#14806a"/>'
    '<path d="M108 84 A26 26 0 1 0 148 84 L148 102 L138 110 H118 L108 102 Z" fill="#14806a"/>'
    '<rect x="121" y="72" width="14" height="26" rx="3" fill="url(#shield)"/>'
    '</g>'),
    lin("shield", "#ffffff", "#d9f3ea", 0, 0, 0, 1), angle=(0, 0, 1, 1))

ICONS["wavplay"] = app("#ff7a8f", "#d81e5b", (
    '<path d="M102 74 L178 58 V158" fill="none" stroke="#ffffff" stroke-width="14" stroke-linejoin="round"/>'
    '<path d="M102 74 V172" fill="none" stroke="#ffffff" stroke-width="14"/>'
    '<ellipse cx="84" cy="174" rx="24" ry="19" fill="#ffffff" transform="rotate(-18 84 174)"/>'
    '<ellipse cx="160" cy="160" rx="24" ry="19" fill="#ffffff" transform="rotate(-18 160 160)"/>'), angle=(0, 0, 1, 1))

petals = []
cols = ["#ff9f43", "#feca57", "#1dd1a1", "#48dbfb", "#54a0ff", "#7d5fff", "#ff6b6b", "#ff9ff3"]
for i, col in enumerate(cols):
    petals.append(f'<ellipse cx="128" cy="88" rx="24" ry="40" fill="{col}" fill-opacity=".85" transform="rotate({i * 45} 128 128)"/>')
ICONS["imageview"] = app("#ffffff", "#e6eaf1", "".join(petals))

ICONS["shot"] = app("#9b8cff", "#5536d6", (
    '<g fill="none" stroke="#ffffff" stroke-width="13" stroke-linecap="round" stroke-linejoin="round">'
    '<path d="M60 96 V70 Q60 60 70 60 H96"/><path d="M160 60 H186 Q196 60 196 70 V96"/>'
    '<path d="M196 160 V186 Q196 196 186 196 H160"/><path d="M96 196 H70 Q60 196 60 186 V160"/></g>'
    '<circle cx="128" cy="128" r="30" fill="#ffffff"/><circle cx="128" cy="128" r="16" fill="#6c4cf0"/>'), angle=(0, 0, 1, 1))

ICONS["mines"] = app("#86e05f", "#23944a", (
    '<path d="M150 82 Q168 60 186 66" fill="none" stroke="#e7d3a6" stroke-width="7" stroke-linecap="round"/>'
    '<circle cx="190" cy="64" r="16" fill="#ffd23f" filter="url(#glow)"/><circle cx="190" cy="64" r="7" fill="#fff6c2"/>'
    '<circle cx="118" cy="144" r="58" fill="url(#bomb)"/>'
    '<rect x="132" y="76" width="30" height="22" rx="5" fill="#3a3f48" transform="rotate(35 147 87)"/>'
    '<ellipse cx="96" cy="120" rx="16" ry="10" fill="#ffffff" fill-opacity=".45" transform="rotate(-35 96 120)"/>'),
    rad("bomb", "#5b616b", "#0d0f12", .35, .3, .85))

ICONS["snake"] = app("#5ee7a0", "#0f9f6e", (
    # a classic snake-game body on a faint grid: segments, head with eye, apple
    "".join(f'<rect x="{x}" y="{y}" width="34" height="34" rx="10" fill="#ffffff" fill-opacity=".10"/>' for x in (54, 92, 130, 168) for y in (54, 92, 130, 168))
    + '<path d="M71 185 H109 V147 H185 V109" fill="none" stroke="#0a6b48" stroke-opacity=".35" stroke-width="30" stroke-linecap="round" stroke-linejoin="round" transform="translate(0 4)"/>'
    + '<path d="M71 185 H109 V147 H185 V109" fill="none" stroke="url(#body)" stroke-width="30" stroke-linecap="round" stroke-linejoin="round"/>'
    + '<circle cx="185" cy="98" r="19" fill="#ffffff"/><circle cx="191" cy="93" r="5" fill="#0a6b48"/>'
    + '<circle cx="109" cy="71" r="17" fill="#ff4d5e"/><path d="M109 54 Q114 44 124 46" fill="none" stroke="#1f7a3f" stroke-width="5" stroke-linecap="round"/>'
    + '<circle cx="103" cy="65" r="5" fill="#ffffff" fill-opacity=".55"/>'),
    lin("body", "#ffffff", "#d7ffe9", 0, 0, 1, 1))

ICONS["studio3d"] = app("#2c3350", "#0b0d18", (
    '<circle cx="128" cy="132" r="70" fill="#ff9a4d" fill-opacity=".35" filter="url(#glow)"/>'
    '<path d="M128 54 L196 92 L128 130 L60 92 Z" fill="url(#ctop)"/>'
    '<path d="M60 92 L128 130 V208 L60 170 Z" fill="url(#cleft)"/>'
    '<path d="M196 92 L128 130 V208 L196 170 Z" fill="url(#cright)"/>'
    '<path d="M128 130 V208" stroke="#ffffff" stroke-opacity=".35" stroke-width="2"/>'),
    lin("ctop", "#ffe3b0", "#ffc266", 0, 0, 0, 1) + lin("cleft", "#ff9a4d", "#e85d12", 0, 0, 0, 1) + lin("cright", "#c2410c", "#7c2a06", 0, 0, 0, 1),
    angle=(0, 0, 1, 1))

ICONS["launcher"] = app("#ffb547", "#d8641a", (
    '<circle cx="124" cy="132" r="54" fill="none" stroke="#ffffff" stroke-width="22"/>'
    '<circle cx="168" cy="88" r="20" fill="#fff4d6"/>'), angle=(0, 0, 1, 1))

ICONS["app"] = app("#b18cff", "#5f3dd6", "".join(
    f'<rect x="{x}" y="{y}" width="56" height="56" rx="16" fill="#ffffff" fill-opacity="{o}"/>'
    for (x, y, o) in [(66, 66, 1), (134, 66, .8), (66, 134, .8), (134, 134, .6)]), angle=(0, 0, 1, 1))

# ---- brand mark (no tile) --------------------------------------------------------------------
ICONS["logo"] = svg(
    '<circle cx="122" cy="134" r="78" fill="none" stroke="url(#ring)" stroke-width="34"/>'
    '<circle cx="182" cy="72" r="30" fill="url(#sun)"/>',
    lin("ring", "#ffc35c", "#c2561a", 0, 0, 1, 1) + rad("sun", "#fff8e6", "#ffc24d", .4, .35, .7))

# ---- file types and devices (no tile) ---------------------------------------------------------------
ICONS["folder"] = bare('<g transform="translate(-8 -8) scale(1.06)">' + FOLDER + '</g>', FOLDER_DEFS)
ICONS["document"] = bare(
    '<path d="M64 36 H152 L200 84 V208 Q200 222 186 222 H70 Q56 222 56 208 V50 Q56 36 70 36 Z" fill="url(#doc)"/>'
    '<path d="M152 36 L200 84 H166 Q152 84 152 70 Z" fill="#d5dbe6"/>'
    + "".join(f'<rect x="80" y="{y}" width="{w}" height="9" rx="4.5" fill="{c}"/>' for y, w, c in [(110, 96, "#4c8dff"), (134, 96, "#b6bfcc"), (156, 96, "#b6bfcc"), (178, 60, "#b6bfcc")]),
    lin("doc", "#ffffff", "#eef1f6", 0, 0, 0, 1))
ICONS["disk"] = bare(
    '<rect x="40" y="76" width="176" height="104" rx="22" fill="url(#dk)"/>'
    '<rect x="56" y="140" width="144" height="4" rx="2" fill="#000" fill-opacity=".15"/>'
    '<circle cx="184" cy="160" r="7" fill="#3ee08a"/>', lin("dk", "#e3e7ee", "#9ba5b5", 0, 0, 0, 1))
ICONS["usb"] = bare(
    '<rect x="100" y="36" width="56" height="54" rx="6" fill="url(#mt)"/><rect x="114" y="52" width="10" height="10" fill="#6b7280"/><rect x="132" y="52" width="10" height="10" fill="#6b7280"/>'
    '<rect x="84" y="86" width="88" height="134" rx="20" fill="url(#ub)"/><circle cx="128" cy="190" r="6" fill="#3ee08a"/>',
    lin("mt", "#f1f3f6", "#b8bfca", 0, 0, 0, 1) + lin("ub", "#4c8dff", "#2453c8", 0, 0, 0, 1))
ICONS["info"] = bare('<circle cx="128" cy="128" r="96" fill="url(#ib)"/><rect x="116" y="112" width="24" height="76" rx="12" fill="#fff"/><circle cx="128" cy="80" r="14" fill="#fff"/>',
                    lin("ib", "#5aa8ff", "#1f5fe0", 0, 0, 0, 1))
ICONS["warning"] = bare('<path d="M128 34 Q140 34 147 46 L228 190 Q234 202 228 212 Q222 222 208 222 H48 Q34 222 28 212 Q22 202 28 190 L109 46 Q116 34 128 34 Z" fill="url(#wb)"/>'
                       '<rect x="116" y="92" width="24" height="74" rx="12" fill="#3a2600"/><circle cx="128" cy="190" r="14" fill="#3a2600"/>',
                       lin("wb", "#ffd75e", "#f39a1b", 0, 0, 0, 1))
ICONS["error"] = bare('<circle cx="128" cy="128" r="96" fill="url(#eb)"/><path d="M96 96 L160 160 M160 96 L96 160" stroke="#fff" stroke-width="22" stroke-linecap="round"/>',
                     lin("eb", "#ff7a7a", "#d42a3a", 0, 0, 0, 1))

# ---- monochrome glyphs (24-unit grid, tinted at runtime) ------------------------------------------
GLYPHS = {
    "g-search": '<circle cx="11" cy="11" r="7"/><path d="M20 20 L16 16"/>',
    "g-network": '<circle cx="12" cy="12" r="8.5"/><path d="M3.5 12 H20.5"/><path d="M12 3.5 C9 6.5 9 17.5 12 20.5"/><path d="M12 3.5 C15 6.5 15 17.5 12 20.5"/>',
    "g-volume": '<path d="M11 5.5 L6.5 9 H4 Q3 9 3 10 V14 Q3 15 4 15 H6.5 L11 18.5 Z" fill="#fff"/><path d="M15.5 9 Q17 12 15.5 15"/><path d="M18.5 6.5 Q21.5 12 18.5 17.5"/>',
    "g-power": '<path d="M12 3 V11"/><path d="M6.4 6.4 A8 8 0 1 0 17.6 6.4"/>',
    "g-restart": '<path d="M4 12 A8 8 0 1 0 6.3 6.3"/><path d="M4 4 V9 H9"/>',
    "g-back": '<path d="M19 12 H5"/><path d="M11 6 L5 12 L11 18"/>',
    "g-forward": '<path d="M5 12 H19"/><path d="M13 6 L19 12 L13 18"/>',
    "g-up": '<path d="M12 19 V5"/><path d="M6 11 L12 5 L18 11"/>',
    "g-refresh": '<path d="M20 12 A8 8 0 1 1 17.7 6.3"/><path d="M20 4 V9 H15"/>',
    "g-plus": '<path d="M12 5 V19"/><path d="M5 12 H19"/>',
    "g-close": '<path d="M6 6 L18 18"/><path d="M18 6 L6 18"/>',
    "g-play": '<path d="M7 4.5 L19 12 L7 19.5 Z" fill="#fff"/>',
    "g-pause": '<rect x="6" y="5" width="4" height="14" rx="1" fill="#fff"/><rect x="14" y="5" width="4" height="14" rx="1" fill="#fff"/>',
    "g-stop": '<rect x="6" y="6" width="12" height="12" rx="2" fill="#fff"/>',
    "g-grid": '<rect x="4" y="4" width="6" height="6" rx="1.5"/><rect x="14" y="4" width="6" height="6" rx="1.5"/><rect x="4" y="14" width="6" height="6" rx="1.5"/><rect x="14" y="14" width="6" height="6" rx="1.5"/>',
}
for k, v in GLYPHS.items():
    ICONS[k] = mono(v)

# ---- mouse pointer (32x32, hot spot at (5, 3)) ---------------------------------------------
# Drawn on a 32-unit grid scaled to 256: a crisp dark arrow with a white
# outline and a soft shadow, like current desktop pointers.
ICONS["cursor"] = svg(
    '<g transform="scale(8)">'
    '<path d="M5 3 L5 24 L10.2 19.3 L13.6 27 L17.2 25.4 L13.9 17.9 L21 17.6 Z" fill="#000" fill-opacity=".35" transform="translate(0.6 1.4)" filter="url(#cs)"/>'
    '<path d="M5 3 L5 24 L10.2 19.3 L13.6 27 L17.2 25.4 L13.9 17.9 L21 17.6 Z" fill="#16181d" stroke="#ffffff" stroke-width="1.6" stroke-linejoin="round"/>'
    '</g>',
    '<filter id="cs" x="-30%" y="-30%" width="160%" height="160%"><feGaussianBlur stdDeviation=".9"/></filter>')
SPECIAL_SIZES = {"cursor": [32, 64]}


def bleed(img):
    """Give fully transparent pixels the colour of their nearest opaque
    neighbour so scaling never produces dark fringes."""
    img = img.convert("RGBA")
    w, h = img.size
    px = img.load()
    src = [[px[x, y] for x in range(w)] for y in range(h)]
    for _ in range(3):
        changed = []
        for y in range(h):
            for x in range(w):
                if src[y][x][3] == 0:
                    acc = [0, 0, 0, 0]
                    for dy in (-1, 0, 1):
                        for dx in (-1, 0, 1):
                            xx, yy = x + dx, y + dy
                            if 0 <= xx < w and 0 <= yy < h and src[yy][xx][3] > 0:
                                q = src[yy][xx]
                                acc[0] += q[0]; acc[1] += q[1]; acc[2] += q[2]; acc[3] += 1
                    if acc[3]:
                        changed.append((x, y, (acc[0] // acc[3], acc[1] // acc[3], acc[2] // acc[3], 0)))
        for x, y, v in changed:
            src[y][x] = v
    out = Image.new("RGBA", (w, h))
    out.putdata([p for row in src for p in row])
    return out


def main():
    os.makedirs(SRC, exist_ok=True)
    os.makedirs(OUT, exist_ok=True)
    only = set(sys.argv[1:])
    for name, data in ICONS.items():
        if only and name not in only:
            continue
        sp = os.path.join(SRC, name + ".svg")
        with open(sp, "w") as f:
            f.write(data)
        sizes = SPECIAL_SIZES.get(name) or (GLYPH_SIZES if name.startswith("g-") else APP_SIZES)
        for s in sizes:
            op = os.path.join(OUT, f"{name}-{s}.png")
            # Render at 4x and downsample: crisper small sizes than direct rendering.
            big = s * 4
            subprocess.run(["rsvg-convert", "-w", str(big), "-h", str(big), "-o", op, sp], check=True)
            im = Image.open(op).convert("RGBA").resize((s, s), Image.LANCZOS)
            bleed(im).save(op, optimize=True)
        print("icon", name)


if __name__ == "__main__":
    main()
