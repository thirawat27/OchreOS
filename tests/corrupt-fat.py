#!/usr/bin/env python3
"""Corrupt an Ochre FAT32 disk image (MBR, partition at 1 MiB) like a crash
would: set the in-use (dirty) mark, leave a lost cluster chain and make the
two FAT copies differ. Used to test the automatic repair at boot and the
Repair & Recovery app:

    python3 tests/corrupt-fat.py build/usb-aarch64.img      # repaired at mount
    python3 tests/corrupt-fat.py --no-dirty build/usb-aarch64.img  # found by "Check disk"

(/home is ext4 since the data disk switched file systems; FAT32 is used for
USB sticks and the boot volume, so use a FAT USB image here.)

Afterwards  on the partition reports the problems; after the
repair it reports a clean file system."""
import struct
import sys

args = [a for a in sys.argv[1:] if not a.startswith("--")]
if len(args) != 1:
    sys.exit("usage: corrupt-fat.py [--no-dirty] IMAGE")
img = args[0]
set_dirty = "--no-dirty" not in sys.argv
PART = 1 << 20
f = open(img, "r+b")


def rd(off, n):
    f.seek(PART + off)
    return f.read(n)


def wr(off, data):
    f.seek(PART + off)
    f.write(data)


bs = rd(0, 512)
bps, spc, rsvd, nfats = struct.unpack_from("<HBHB", bs, 11)
fatsz = struct.unpack_from("<I", bs, 36)[0]
root = struct.unpack_from("<I", bs, 44)[0]
fat0 = rsvd * bps
data0 = (rsvd + nfats * fatsz) * bps
csize = spc * bps
nclus = (struct.unpack_from("<I", bs, 32)[0] - rsvd - nfats * fatsz) // spc


def fat_get(i, copy=0):
    return struct.unpack("<I", rd(fat0 + copy * fatsz * bps + i * 4, 4))[0] & 0x0FFFFFFF


def fat_set(i, v, copies=None):
    for c in (copies if copies is not None else range(nfats)):
        off = fat0 + c * fatsz * bps + i * 4
        old = struct.unpack("<I", rd(off, 4))[0]
        wr(off, struct.pack("<I", (old & 0xF0000000) | (v & 0x0FFFFFFF)))


# 1. dirty mark: clear the "clean shutdown" bit (27) of FAT[1] in every copy.
for c in range(nfats if set_dirty else 0):
    off = fat0 + c * fatsz * bps + 4
    v = struct.unpack("<I", rd(off, 4))[0]
    wr(off, struct.pack("<I", v & ~0x08000000))

# 2. a lost chain of 3 clusters near the end of the volume.
free = [c for c in range(nclus + 1, 2, -1) if fat_get(c) == 0][:3]
free.sort()
for a, b in zip(free, free[1:]):
    fat_set(a, b)
fat_set(free[-1], 0x0FFFFFFF)
for c in free:
    wr(data0 + (c - 2) * csize, b"lost data from an interrupted write\n".ljust(64, b"."))

# 3. the second FAT copy disagrees on one more free cluster.
other = [c for c in range(nclus + 1, 2, -1) if fat_get(c) == 0 and c not in free][0]
fat_set(other, 1234, copies=[1])

print(f"cluster size {csize}, {nclus} clusters, root {root}; lost chain {free}, FAT2 differs at {other}")
f.close()
