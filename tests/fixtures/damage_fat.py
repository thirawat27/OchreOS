"""Make a FAT32 image look like it was in use when the power went out.

  damage_fat.py IMAGE

* clears the "clean shutdown" bit in FAT[1] (the volume is dirty), and
* marks a free cluster as the end of a chain no file owns (a lost cluster,
  as left by a write that never reached its directory entry).

The Ochre kernel must notice both when it mounts the volume, repair them,
and leave a volume that `fsck.fat -n` reports as clean.
"""
import struct
import sys

CLEAN_SHUTDOWN = 0x0800_0000
END_OF_CHAIN = 0x0FFF_FFFF


def main(path):
    with open(path, "r+b") as f:
        boot = f.read(512)
        if boot[510:512] != b"\x55\xaa":
            sys.exit("not a FAT boot sector")
        bytes_per_sector, sectors_per_cluster, reserved, fats = struct.unpack_from("<HBHB", boot, 11)
        sectors_per_fat = struct.unpack_from("<I", boot, 36)[0]
        total = struct.unpack_from("<I", boot, 32)[0]
        if sectors_per_fat == 0 or bytes_per_sector != 512:
            sys.exit("not a FAT32 volume with 512-byte sectors")
        data_start = reserved + fats * sectors_per_fat
        clusters = (total - data_start) // sectors_per_cluster
        fat_bytes = sectors_per_fat * bytes_per_sector
        for copy in range(fats):
            base = (reserved + copy * sectors_per_fat) * bytes_per_sector
            f.seek(base)
            table = bytearray(f.read(fat_bytes))
            fat1 = struct.unpack_from("<I", table, 4)[0]
            struct.pack_into("<I", table, 4, fat1 & ~CLEAN_SHUTDOWN)
            # A free cluster well past the files on the stick becomes a lost chain.
            lost = min(clusters - 1, 1000)
            if struct.unpack_from("<I", table, lost * 4)[0] & 0x0FFF_FFFF != 0:
                sys.exit(f"cluster {lost} is not free")
            struct.pack_into("<I", table, lost * 4, END_OF_CHAIN)
            f.seek(base)
            f.write(table)
    print(f"damaged {path}: dirty, lost cluster")


if __name__ == "__main__":
    main(sys.argv[1])
