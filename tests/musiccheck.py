#!/usr/bin/env python3
"""Check a WAV capture of DOOM (tests/doom-music.txt) for music.

QEMU's wav backend records only while the guest streams audio, so the file
starts with the self-test tone (~0.2 s), then DOOM's stream: first the
title screen, where nothing but the intro music (D_INTROA) can sound, then
the demo with level music and sound effects.

For each half second this prints the level, the zero-crossing rate and the
strongest notes (a DFT on the semitone grid). The check passes when the
title-screen window (1.0-4.0 s by default) is clearly non-silent and tonal:
its spectral energy concentrates on a few semitone pitches, as FM notes do,
rather than spreading out like noise. Standard library only.
"""

import math
import struct
import sys
import wave

NOTES = range(28, 100)  # E1 .. E7


def load(path):
    w = wave.open(path)
    rate, ch, sw, n = w.getframerate(), w.getnchannels(), w.getsampwidth(), w.getnframes()
    if sw != 2:
        sys.exit("expected 16-bit samples")
    s = struct.unpack("<%dh" % (n * ch), w.readframes(n)[: n * ch * 2])
    mono = [sum(s[i : i + ch]) / ch for i in range(0, len(s), ch)]
    return rate, mono


def name(note):
    return "C C#D D#E F F#G G#A A#B "[(note % 12) * 2 :][:2].strip() + str(note // 12 - 1)


def analyse(rate, x):
    """(rms, zero-crossing Hz, tonality 0..1, top notes) of a window."""
    n = len(x)
    rms = math.sqrt(sum(v * v for v in x) / n)
    zc = sum(1 for i in range(1, n) if (x[i - 1] < 0) != (x[i] < 0)) * rate / 2 / n
    # Decimate by 4 (to ~11 kHz) for the DFT: enough for notes up to E7.
    d = [sum(x[i : i + 4]) / 4 for i in range(0, n - 3, 4)]
    r = rate / 4
    hann = [0.5 - 0.5 * math.cos(2 * math.pi * i / (len(d) - 1)) for i in range(len(d))]
    d = [a * b for a, b in zip(d, hann)]
    power = []
    for note in NOTES:
        f = 440 * 2 ** ((note - 69) / 12)
        w = 2 * math.pi * f / r
        re = sum(v * math.cos(w * i) for i, v in enumerate(d))
        im = sum(v * math.sin(w * i) for i, v in enumerate(d))
        power.append((re * re + im * im, note))
    total = sum(p for p, _ in power) or 1
    top = sorted(power, reverse=True)[:4]
    tonality = sum(p for p, _ in top) / total
    return rms, zc, tonality, [n for _, n in top]


def main():
    path = sys.argv[1] if len(sys.argv) > 1 else "build/doom.wav"
    t0 = float(sys.argv[2]) if len(sys.argv) > 2 else 1.0
    t1 = float(sys.argv[3]) if len(sys.argv) > 3 else 4.0
    rate, mono = load(path)
    print("%s: %d Hz, %.1f s" % (path, rate, len(mono) / rate))
    step = rate // 2
    title = []
    for i in range(0, len(mono) - step + 1, step):
        t = i / rate
        rms, zc, ton, top = analyse(rate, mono[i : i + step])
        flag = ""
        if t0 <= t < t1:
            title.append((rms, ton))
            flag = "  <- title screen"
        print("%5.1fs rms %6.0f zc %5.0f Hz tonal %.2f notes %s%s" % (t, rms, zc, ton, " ".join(name(n) for n in top), flag))
    if not title:
        sys.exit("FAIL: capture too short")
    loud = sum(1 for rms, _ in title if rms > 150)
    tonal = sum(1 for rms, ton in title if rms > 150 and ton > 0.35)
    print("title-screen windows: %d, non-silent %d, tonal %d" % (len(title), loud, tonal))
    if loud >= len(title) * 3 // 4 and tonal >= len(title) // 2:
        print("PASS: music present")
    else:
        sys.exit("FAIL: no music on the title screen")


if __name__ == "__main__":
    main()
